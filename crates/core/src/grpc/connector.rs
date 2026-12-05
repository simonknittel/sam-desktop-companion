//! The task of the connector: the client of `TelemetryStream` with HTTP/2
//! without TLS (prior knowledge), as `docs/remote-control-program/grpc-interface.md`
//! of SAM describes. The game has no reflection, thus the client sends the
//! fixed path with an empty request message. The connector does not decode
//! the messages: it gives each message as a frame to the runtime.

use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use chrono::Utc;
use http::header::{CONTENT_TYPE, TE};
use http::{HeaderMap, Method, Request, StatusCode, Uri};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::framing::MessageDecoder;
use super::game_detection::{DetectedGame, GameFinder};
use super::{GrpcConnection, GrpcConnectorState, GrpcTimings};
use crate::channel::ObservedGrpcFrame;
use crate::protocol::{GameContext, GrpcFrame, IsoDateTime};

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

/// Where the task sends its state and its frames
pub(crate) struct GrpcConnectorOutput {
    /// The task ends when each receiver is dropped
    pub(crate) state: watch::Sender<GrpcConnectorState>,
    /// The task waits while the channel is full. It publishes the state of a
    /// new connection before its first frame.
    pub(crate) frames: mpsc::Sender<ObservedGrpcFrame>,
    /// A larger frame does not go up (`maximum_frame_bytes` of the catalog)
    pub(crate) maximum_frame_bytes: usize,
}

impl GrpcConnector {
    /// Starts the task on the current tokio runtime
    pub(crate) fn spawn(
        finder: GameFinder,
        timings: GrpcTimings,
        output: GrpcConnectorOutput,
    ) -> Self {
        Self {
            _task: AbortOnDrop(tokio::spawn(run(finder, timings, output))),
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
fn publish(state: &watch::Sender<GrpcConnectorState>, connection: GrpcConnection) {
    let new_state = GrpcConnectorState {
        connection,
        game: None,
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
async fn run(finder: GameFinder, timings: GrpcTimings, output: GrpcConnectorOutput) {
    let finder = Arc::new(finder);
    let state = &output.state;
    publish(state, GrpcConnection::Connecting);
    let mut delay = timings.start_delay;
    // The tries of the cycle that started
    let mut cycle_attempt_count = 0;

    loop {
        tokio::time::sleep(delay).await;

        let game = find_game(&finder).await;
        let end = read_stream(&game, &timings, &output).await;
        if state.is_closed() || output.frames.is_closed() {
            return;
        }

        match end {
            StreamEnd::MessageNotValid => {
                publish(state, GrpcConnection::MessageNotValid);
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
        publish(state, GrpcConnection::GameNotFound);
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

/// The frames of one stream that do not go up, for the log. The log gets
/// only the counts, never a frame.
#[derive(Default)]
struct StreamCounts {
    /// Byte-identical to the frame before it
    repeated: u64,
    /// Larger than `maximum_frame_bytes`
    too_large: u64,
}

async fn read_stream(
    game: &DetectedGame,
    timings: &GrpcTimings,
    output: &GrpcConnectorOutput,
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
    let context = Arc::new(GameContext {
        game_environment: game.game_environment.clone(),
        game_build: game.game_build.clone(),
        game_version: game.game_version.clone(),
    });
    // The connector is connected to the game only with the first valid
    // message
    let mut has_frames = false;
    let mut decoder = MessageDecoder::default();
    let mut previous_message: Option<Bytes> = None;
    let mut counts = StreamCounts::default();
    let end = loop {
        let chunk = match tokio::time::timeout(timings.idle_timeout, stream.body.data()).await {
            Ok(Some(Ok(chunk))) => chunk,
            Ok(Some(Err(error))) => {
                tracing::debug!(%error, "the stream of the gRPC interface failed");
                break None;
            }
            Ok(None) => {
                if let Ok(Some(trailers)) = stream.body.trailers().await {
                    tracing::info!(
                        grpc_status = grpc_status(&trailers),
                        "the game ended the stream"
                    );
                }
                break None;
            }
            Err(_) => {
                tracing::info!("the stream of the gRPC interface sent no data in time");
                break None;
            }
        };
        // The game sends the next data only after the client releases the
        // window of the flow control
        let _ = stream.body.flow_control().release_capacity(chunk.len());
        // The frames contain no time
        let observed_at = IsoDateTime::from_date_time(Utc::now());
        let received_at = Instant::now();
        decoder.push(&chunk);

        let mut messages = Vec::new();
        let decode_error = loop {
            match decoder.next_message() {
                Ok(Some(message)) => messages.push(message),
                Ok(None) => break None,
                Err(error) => break Some(error),
            }
        };
        for message in messages {
            if !has_frames {
                has_frames = true;
                tracing::info!("the gRPC connector is connected to the game");
                output.state.send_modify(|current| {
                    current.connection = GrpcConnection::Connected;
                    current.game = Some(game.clone());
                });
            }
            if previous_message.as_ref() == Some(&message) {
                counts.repeated += 1;
                continue;
            }
            previous_message = Some(message.clone());
            if message.len() > output.maximum_frame_bytes {
                if counts.too_large == 0 {
                    tracing::warn!("a frame of the gRPC interface is too large to go up");
                }
                counts.too_large += 1;
                continue;
            }
            let Some(observed_at) = observed_at.clone() else {
                continue;
            };
            let frame = ObservedGrpcFrame {
                game: Arc::clone(&context),
                frame: GrpcFrame {
                    observed_at,
                    bytes: message,
                },
                received_at,
            };
            if output.frames.send(frame).await.is_err() {
                return StreamEnd::Ended;
            }
        }
        if let Some(error) = decode_error {
            tracing::warn!(%error, "a message of the gRPC interface is not valid");
            break Some(StreamEnd::MessageNotValid);
        }
    };

    if counts.repeated + counts.too_large > 0 {
        tracing::info!(
            repeated = counts.repeated,
            too_large = counts.too_large,
            "the gRPC connector did not give all frames of the stream"
        );
    }
    match end {
        Some(end) => end,
        None if has_frames => StreamEnd::Ended,
        None => StreamEnd::NotReached,
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::{mpsc, watch};

    use super::{GrpcConnector, GrpcConnectorOutput};
    use crate::grpc::{DEFAULT_GAME_GRPC_ADDRESS, GameFinder, GrpcConnectorState, GrpcTimings};
    use crate::log_file::LogFileHeaderRule;

    /// A smoke test against the running game on the default port, also from
    /// WSL2. It tells no value of the game.
    #[tokio::test]
    #[ignore = "needs the running game with its gRPC interface"]
    async fn reads_the_frames_of_the_running_game() {
        let (state, _state) = watch::channel(GrpcConnectorState::default());
        let (frames, mut frame_receiver) = mpsc::channel(1);
        let finder = GameFinder {
            installation_folder: None,
            default_address: DEFAULT_GAME_GRPC_ADDRESS,
            header_rule: LogFileHeaderRule::load().expect("the header rule"),
        };
        let output = GrpcConnectorOutput {
            state,
            frames,
            maximum_frame_bytes: usize::MAX,
        };
        let _connector = GrpcConnector::spawn(finder, GrpcTimings::new(), output);

        let frame = tokio::time::timeout(Duration::from_secs(10), frame_receiver.recv())
            .await
            .expect("a frame within 10 seconds")
            .expect("the connector runs");
        assert!(!frame.frame.bytes.is_empty());
    }
}
