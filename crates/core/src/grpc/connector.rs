//! The task of the connector: the client of `TelemetryStream` with HTTP/2
//! without TLS (prior knowledge), as `docs/remote-control-program/grpc-interface.md`
//! of SAM describes. The game has no reflection, thus the client sends the
//! fixed path with an empty request message.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, TimeDelta, Utc};
use http::header::{CONTENT_TYPE, TE};
use http::{HeaderMap, Method, Request, StatusCode, Uri};
use prost::Message as _;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::framing::MessageDecoder;
use super::game_detection::{DetectedGame, GameFinder};
use super::mapping::map_frame;
use super::telemetry::TelemetryFrame;
use super::{GrpcConnection, GrpcConnectorState, GrpcObservation, GrpcTimings};
use crate::protocol::{IsoDateTime, StateCapabilityId, StateValue};

const TELEMETRY_STREAM_PATH: &str = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream";

/// The empty request message with its framing: not compressed, length 0
const EMPTY_REQUEST_MESSAGE: [u8; 5] = [0; 5];

const GRPC_CONTENT_TYPE: &str = "application/grpc";

/// Stops the task at its drop
struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The handle of the connector task. A drop stops the task and closes the
/// connection to the game.
pub(crate) struct GrpcConnector {
    _task: AbortOnDrop,
}

impl GrpcConnector {
    /// Starts the task on the current tokio runtime. It publishes its state
    /// to `state`, and ends when each receiver is dropped.
    pub(crate) fn spawn(
        finder: GameFinder,
        timings: GrpcTimings,
        state: watch::Sender<GrpcConnectorState>,
    ) -> Self {
        Self {
            _task: AbortOnDrop(tokio::spawn(run(finder, timings, state))),
        }
    }
}

enum StreamEnd {
    /// No connection, the game did not accept the call, or the stream ended
    /// before its first valid frame
    NotReached,
    /// The stream ended after one or more valid frames
    Ended,
    /// A message does not match the definitions
    MessageNotValid,
}

/// Publishes a state without a connection
fn publish(
    state: &watch::Sender<GrpcConnectorState>,
    connection: GrpcConnection,
    next_attempt_at: Option<DateTime<Utc>>,
) {
    let new_state = GrpcConnectorState {
        connection,
        game: None,
        next_attempt_at,
        observation: None,
    };
    state.send_if_modified(|current| {
        let is_changed = *current != new_state;
        *current = new_state;
        is_changed
    });
}

/// A panic of the search gives the default address
async fn find_game(finder: &Arc<GameFinder>) -> DetectedGame {
    let search = Arc::clone(finder);
    tokio::task::spawn_blocking(move || search.find())
        .await
        .unwrap_or_else(|_| finder.default_game())
}

/// One try after the start delay of `GrpcTimings`, then the cycle of the
/// tries: one try after each delay of the cycle, then one try after each
/// later delay. The end of a connection starts the cycle again. Only a
/// message that does not match the definitions ends the task.
async fn run(finder: GameFinder, timings: GrpcTimings, state: watch::Sender<GrpcConnectorState>) {
    let finder = Arc::new(finder);
    let mut out_of_range = OutOfRangeCounts::default();
    publish(&state, GrpcConnection::Connecting, None);
    let mut delay = timings.start_delay;
    // The tries of the cycle that started
    let mut cycle_attempt_count = 0;

    loop {
        tokio::time::sleep(delay).await;

        let game = find_game(&finder).await;
        let end = read_stream(&game, &timings, &state, &mut out_of_range).await;
        out_of_range.log_and_reset();
        if state.is_closed() {
            return;
        }

        match end {
            StreamEnd::MessageNotValid => {
                publish(&state, GrpcConnection::MessageNotValid, None);
                return;
            }
            StreamEnd::NotReached => {
                if cycle_attempt_count == timings.attempt_delays.len() {
                    tracing::info!("the gRPC connector does not reach the game");
                }
            }
            StreamEnd::Ended => {
                cycle_attempt_count = 0;
                tracing::info!("the stream of the gRPC interface of the game ended");
            }
        }
        delay = timings.attempt_delay(cycle_attempt_count);
        cycle_attempt_count += 1;
        let next_attempt_at = TimeDelta::from_std(delay)
            .ok()
            .and_then(|delay| Utc::now().checked_add_signed(delay));
        publish(&state, GrpcConnection::GameNotFound, next_attempt_at);
    }
}

/// The value of `grpc-status`, for the log
fn grpc_status(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("grpc-status")
        .and_then(|value| value.to_str().ok())
}

/// The response body of an accepted call, with the task that drives the
/// HTTP/2 connection
struct OpenStream {
    body: h2::RecvStream,
    _connection: AbortOnDrop,
}

#[derive(Debug, thiserror::Error)]
enum OpenError {
    #[error(transparent)]
    Connect(#[from] std::io::Error),
    #[error(transparent)]
    Http2(#[from] h2::Error),
    #[error(transparent)]
    Request(#[from] http::Error),
    #[error("the game refused the call (HTTP status {status}, gRPC status {grpc_status:?})")]
    Refused {
        status: StatusCode,
        grpc_status: Option<String>,
    },
}

async fn open_stream(address: SocketAddr) -> Result<OpenStream, OpenError> {
    let socket = TcpStream::connect(address).await?;
    socket.set_nodelay(true)?;
    let (client, connection) = h2::client::handshake(socket).await?;
    let connection = AbortOnDrop(tokio::spawn(async move {
        // The calls of the stream get the error of the connection
        let _ = connection.await;
    }));

    let uri = Uri::builder()
        .scheme("http")
        .authority(address.to_string())
        .path_and_query(TELEMETRY_STREAM_PATH)
        .build()?;
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(CONTENT_TYPE, GRPC_CONTENT_TYPE)
        .header(TE, "trailers")
        .body(())?;
    let mut client = client.ready().await?;
    let (response, mut request_body) = client.send_request(request, false)?;
    request_body.send_data(Bytes::from_static(&EMPTY_REQUEST_MESSAGE), true)?;

    let (parts, body) = response.await?.into_parts();
    let is_grpc = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|content_type| content_type.starts_with(GRPC_CONTENT_TYPE));
    // A response with `grpc-status` in its headers has no messages
    // ("Trailers-Only"), for example for an unknown method
    let grpc_status = grpc_status(&parts.headers);
    if parts.status != StatusCode::OK || !is_grpc || grpc_status.is_some() {
        return Err(OpenError::Refused {
            status: parts.status,
            grpc_status: grpc_status.map(str::to_owned),
        });
    }

    Ok(OpenStream {
        body,
        _connection: connection,
    })
}

async fn read_stream(
    game: &DetectedGame,
    timings: &GrpcTimings,
    state: &watch::Sender<GrpcConnectorState>,
    out_of_range: &mut OutOfRangeCounts,
) -> StreamEnd {
    let mut stream =
        match tokio::time::timeout(timings.connect_timeout, open_stream(game.address)).await {
            Ok(Ok(stream)) => stream,
            Ok(Err(error)) => {
                tracing::debug!(%error, "the gRPC connector did not open the stream");
                return StreamEnd::NotReached;
            }
            Err(_) => return StreamEnd::NotReached,
        };
    // The connector is connected to the game only with the first valid frame
    let mut has_frames = false;
    let mut decoder = MessageDecoder::default();
    let mut repeated_frames = RepeatedFrames::default();
    loop {
        let chunk = match tokio::time::timeout(timings.idle_timeout, stream.body.data()).await {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(Some(Err(error))) => {
                tracing::debug!(%error, "the stream of the gRPC interface failed");
                break;
            }
            Ok(None) => {
                if let Ok(Some(trailers)) = stream.body.trailers().await {
                    tracing::info!(
                        grpc_status = grpc_status(&trailers),
                        "the game ended the stream"
                    );
                }
                break;
            }
            Err(_) => {
                tracing::info!("the stream of the gRPC interface sent no data in time");
                break;
            }
        };
        // The game sends the next data only after the client releases the
        // window of the flow control
        let _ = stream.body.flow_control().release_capacity(chunk.len());
        // The frames contain no time
        let observed_at = IsoDateTime::from_date_time(Utc::now());
        decoder.push(&chunk);

        loop {
            let message = match decoder.next_message() {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(error) => {
                    tracing::warn!(%error, "a message of the gRPC interface is not valid");
                    return StreamEnd::MessageNotValid;
                }
            };
            if repeated_frames.is_paused(&message, Instant::now(), timings.repeated_frame_limit) {
                continue;
            }
            let frame = match TelemetryFrame::decode(message) {
                Ok(frame) => frame,
                // The error names the message and the field, but no value
                Err(error) => {
                    tracing::warn!(%error, "a message of the gRPC interface does not match the definitions");
                    return StreamEnd::MessageNotValid;
                }
            };
            if !has_frames {
                has_frames = true;
                tracing::info!("the gRPC connector is connected to the game");
            }
            let Some(observed_at) = observed_at.clone() else {
                continue;
            };
            let values = out_of_range.keep_valid(map_frame(&frame));
            state.send_modify(|current| {
                current.connection = GrpcConnection::Connected;
                current.game.get_or_insert_with(|| game.clone());
                current.next_attempt_at = None;
                current.observation = Some(Arc::new(GrpcObservation {
                    observed_at,
                    values,
                }));
            });
        }
    }

    if has_frames {
        StreamEnd::Ended
    } else {
        StreamEnd::NotReached
    }
}

/// The byte-identical frames of a stream. In the main menu, the game repeats
/// the last frame of the universe until it quits. Thus the frames show a
/// player in the universe. After `GrpcTimings::repeated_frame_limit`, the
/// frames give no values until a frame differs: the values at the consumers
/// become stale.
#[derive(Default)]
struct RepeatedFrames {
    /// The last message, and the arrival of its first copy
    last: Option<(Bytes, Instant)>,
    is_paused: bool,
}

impl RepeatedFrames {
    /// True when the message gives no values
    fn is_paused(&mut self, message: &Bytes, now: Instant, limit: Duration) -> bool {
        match &self.last {
            Some((last_message, first_arrival)) if last_message == message => {
                if !self.is_paused && now.saturating_duration_since(*first_arrival) >= limit {
                    self.is_paused = true;
                    tracing::info!(
                        "the frames of the game stay the same: the gRPC connector gives no values"
                    );
                }
            }
            _ => {
                if self.is_paused {
                    self.is_paused = false;
                    tracing::info!("the frames of the game change again");
                }
                self.last = Some((message.clone(), now));
            }
        }
        self.is_paused
    }
}

/// The values that the schema of their capability refuses, by the
/// capability and the name of the field. The log gets only the names and
/// the counts, never a value.
#[derive(Default)]
struct OutOfRangeCounts(BTreeMap<(StateCapabilityId, &'static str), u64>);

impl OutOfRangeCounts {
    /// Removes the values that the schema refuses, and counts them
    fn keep_valid(&mut self, values: Vec<StateValue>) -> Vec<StateValue> {
        values
            .into_iter()
            .filter(|value| {
                let Some(field) = value.field_out_of_range() else {
                    return true;
                };
                let count = self.0.entry((value.capability_id(), field)).or_insert(0);
                if *count == 0 {
                    tracing::warn!(
                        capability_id = value.capability_id().as_str(),
                        field,
                        "the gRPC connector drops values outside the range of the schema"
                    );
                }
                *count += 1;
                false
            })
            .collect()
    }

    /// At the end of each connection to the game
    fn log_and_reset(&mut self) {
        for ((capability_id, field), count) in std::mem::take(&mut self.0) {
            tracing::warn!(
                capability_id = capability_id.as_str(),
                field,
                count,
                "the gRPC connector dropped values outside the range of the schema"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use bytes::Bytes;
    use tokio::net::TcpListener;
    use tokio::sync::watch;
    use tokio::time::{Instant, timeout};

    use super::{AbortOnDrop, GRPC_CONTENT_TYPE, GrpcConnector, RepeatedFrames};
    use crate::grpc::{
        DEFAULT_GAME_GRPC_ADDRESS, GameFinder, GrpcConnection, GrpcConnectorState, GrpcTimings,
    };
    use crate::log_file::LogFileHeaderRule;

    /// Two frames with a field that the definitions do not have
    const FRAME: &[u8] = &[0x08, 0x01];
    const OTHER_FRAME: &[u8] = &[0x08, 0x02];

    /// A game on a free port with one stream: it sends the current frame of
    /// `frame` every 20 milliseconds
    async fn serve_frames(listener: TcpListener, frame: watch::Receiver<Bytes>) {
        let (socket, _) = listener.accept().await.expect("a client");
        let mut connection = h2::server::handshake(socket)
            .await
            .expect("an HTTP/2 client");
        let Some(Ok((_, mut respond))) = connection.accept().await else {
            return;
        };
        let response = http::Response::builder()
            .status(200)
            .header(http::header::CONTENT_TYPE, GRPC_CONTENT_TYPE)
            .body(())
            .expect("a valid response");
        let mut stream = respond
            .send_response(response, false)
            .expect("the response is sent");
        let send_frames = async {
            loop {
                let message = frame.borrow().clone();
                let mut framed = vec![0];
                framed.extend_from_slice(
                    &u32::try_from(message.len())
                        .expect("a short message")
                        .to_be_bytes(),
                );
                framed.extend_from_slice(&message);
                if stream.send_data(framed.into(), false).is_err() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        // The connection sends the data while it waits for a next request
        tokio::select! {
            () = send_frames => {}
            _ = connection.accept() => {}
        }
    }

    /// During the pause, the state of the connector does not change: the
    /// runtime gets no new observation, and the connection stays
    #[tokio::test]
    async fn identical_frames_give_no_new_observation_until_a_frame_differs() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let address = listener.local_addr().expect("a local address");
        let (frame, frame_receiver) = watch::channel(Bytes::from_static(FRAME));
        let _game = AbortOnDrop(tokio::spawn(serve_frames(listener, frame_receiver)));

        let (sender, mut state) = watch::channel(GrpcConnectorState::default());
        let finder = GameFinder {
            installation_folder: None,
            default_address: address,
            header_rule: LogFileHeaderRule::load().expect("the header rule"),
        };
        let repeated_frame_limit = Duration::from_millis(200);
        let timings = GrpcTimings {
            start_delay: Duration::from_millis(10),
            repeated_frame_limit,
            ..GrpcTimings::new()
        };
        let _connector = GrpcConnector::spawn(finder, timings, sender);

        let wait = Duration::from_secs(5);
        timeout(wait, state.wait_for(|state| state.observation.is_some()))
            .await
            .expect("an observation in time")
            .expect("the connector runs");
        tokio::time::sleep(repeated_frame_limit * 2).await;
        let paused = state
            .borrow_and_update()
            .observation
            .clone()
            .expect("an observation");
        tokio::time::sleep(repeated_frame_limit * 2).await;
        assert!(!state.has_changed().expect("the connector runs"));
        assert_eq!(state.borrow().connection, GrpcConnection::Connected);

        frame.send_replace(Bytes::from_static(OTHER_FRAME));
        timeout(
            wait,
            state.wait_for(|state| {
                state
                    .observation
                    .as_ref()
                    .is_some_and(|observation| !Arc::ptr_eq(observation, &paused))
            }),
        )
        .await
        .expect("a new observation in time")
        .expect("the connector runs");
    }

    /// Like the main menu of the game: the same frame for longer than the
    /// limit, then a different frame
    #[test]
    fn identical_frames_give_no_values_after_the_limit_until_a_frame_differs() {
        let limit = Duration::from_secs(10);
        let start = Instant::now();
        let mut frames = RepeatedFrames::default();
        let mut is_paused = |frame: &Bytes, milliseconds: u64| {
            frames.is_paused(frame, start + Duration::from_millis(milliseconds), limit)
        };
        let universe = Bytes::from_static(&[0x0a, 0x02, 0x08, 0x01]);
        let other = Bytes::from_static(&[0x0a, 0x02, 0x08, 0x02]);

        // In the universe, a frame repeats for a short time
        for second in 0..20 {
            let frame = if second % 2 == 0 { &universe } else { &other };
            assert!(!is_paused(frame, second * 1_000));
            assert!(!is_paused(frame, second * 1_000 + 999));
        }

        assert!(!is_paused(&universe, 20_000));
        assert!(!is_paused(&universe, 29_999));
        assert!(is_paused(&universe, 30_000));
        assert!(is_paused(&universe, 90_000));

        // A different frame gives values again, and starts the time again
        assert!(!is_paused(&other, 90_066));
        assert!(!is_paused(&universe, 90_133));
        assert!(!is_paused(&universe, 100_132));
        assert!(is_paused(&universe, 100_133));
    }

    /// A smoke test against the running game on the default port, also from
    /// WSL2. It tells no value of the game.
    #[tokio::test]
    #[ignore = "needs the running game with its gRPC interface"]
    async fn reads_the_values_of_the_running_game() {
        let (sender, mut state) = watch::channel(GrpcConnectorState::default());
        let finder = GameFinder {
            installation_folder: None,
            default_address: DEFAULT_GAME_GRPC_ADDRESS,
            header_rule: LogFileHeaderRule::load().expect("the header rule"),
        };
        let _connector = GrpcConnector::spawn(finder, GrpcTimings::new(), sender);

        let state = tokio::time::timeout(
            Duration::from_secs(10),
            state.wait_for(|state| state.observation.is_some()),
        )
        .await
        .expect("a frame within 10 seconds")
        .expect("the connector runs")
        .clone();
        let observation = state.observation.expect("an observation");
        let capability_ids: Vec<&str> = observation
            .values
            .iter()
            .map(|value| value.capability_id().as_str())
            .collect();
        assert_eq!(
            capability_ids,
            ["player_vitals", "ship_status", "wallet_balance"]
        );
    }
}
