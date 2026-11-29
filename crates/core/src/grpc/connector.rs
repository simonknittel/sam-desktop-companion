//! The task of the connector: the client of `TelemetryStream` with HTTP/2
//! without TLS (prior knowledge), as `docs/remote-control-program/grpc-interface.md`
//! of SAM describes. The game has no reflection, thus the client sends the
//! fixed path with an empty request message.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use bytes::Bytes;
use chrono::Utc;
use http::header::{CONTENT_TYPE, TE};
use http::{HeaderMap, Method, Request, StatusCode, Uri};
use prost::Message as _;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::framing::MessageDecoder;
use super::mapping::map_frame;
use super::telemetry::TelemetryFrame;
use super::{GrpcConnection, GrpcConnectorState, GrpcObservation, GrpcTimings};
use crate::channel::reconnect_delay;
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
        address: SocketAddr,
        timings: GrpcTimings,
        state: watch::Sender<GrpcConnectorState>,
    ) -> Self {
        Self {
            _task: AbortOnDrop(tokio::spawn(run(address, timings, state))),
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

fn publish(state: &watch::Sender<GrpcConnectorState>, connection: GrpcConnection) {
    state.send_if_modified(|current| {
        let is_changed = current.connection != connection || current.observation.is_some();
        *current = GrpcConnectorState {
            connection,
            observation: None,
        };
        is_changed
    });
}

async fn run(address: SocketAddr, timings: GrpcTimings, state: watch::Sender<GrpcConnectorState>) {
    publish(&state, GrpcConnection::Connecting);
    let mut failed_attempt_count: u32 = 0;
    let mut out_of_range = OutOfRangeCounts::default();

    loop {
        let end = read_stream(address, &timings, &state, &mut out_of_range).await;
        out_of_range.log_and_reset();
        if state.is_closed() {
            return;
        }

        match end {
            StreamEnd::MessageNotValid => {
                publish(&state, GrpcConnection::MessageNotValid);
                return;
            }
            StreamEnd::NotReached => {
                failed_attempt_count = failed_attempt_count.saturating_add(1);
                if failed_attempt_count == 1 {
                    tracing::info!("the gRPC connector does not reach the game");
                }
            }
            StreamEnd::Ended => {
                // The next attempt is the first of a new sequence. A stream
                // that ends without a frame makes the delay grow: thus the
                // connector changes the announcement slowly when the game
                // accepts the call and ends it again and again.
                failed_attempt_count = 1;
                tracing::info!("the stream of the gRPC interface of the game ended");
            }
        }
        publish(&state, GrpcConnection::GameNotFound);
        tokio::time::sleep(reconnect_delay(
            timings.first_reconnect_delay,
            timings.maximum_reconnect_delay,
            failed_attempt_count,
        ))
        .await;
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
    address: SocketAddr,
    timings: &GrpcTimings,
    state: &watch::Sender<GrpcConnectorState>,
    out_of_range: &mut OutOfRangeCounts,
) -> StreamEnd {
    let mut stream = match tokio::time::timeout(timings.connect_timeout, open_stream(address)).await
    {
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
    use std::time::Duration;

    use tokio::sync::watch;

    use super::GrpcConnector;
    use crate::grpc::{GAME_GRPC_ADDRESS, GrpcConnectorState, GrpcTimings};

    /// A smoke test against the running game, also from WSL2. It tells no
    /// value of the game.
    #[tokio::test]
    #[ignore = "needs the running game with its gRPC interface"]
    async fn reads_the_values_of_the_running_game() {
        let (sender, mut state) = watch::channel(GrpcConnectorState::default());
        let _connector = GrpcConnector::spawn(GAME_GRPC_ADDRESS, GrpcTimings::new(), sender);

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
