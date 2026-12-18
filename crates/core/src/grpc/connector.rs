//! The task of the connector: the client of `TelemetryStream` with HTTP/2
//! without TLS (prior knowledge), as
//! `docs/architecture/remote-control-program/grpc-interface.md` of SAM
//! describes. The game has no reflection, thus the client sends the fixed path
//! with an empty request message and the passphrase. The connector does not
//! decode the messages: it gives each message as a frame to the runtime.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use super::call::{
    AbortOnDrop, CallError, OpenCall, RESOURCE_EXHAUSTED_STATUS, UNAUTHENTICATED_STATUS,
    UNAVAILABLE_STATUS, call, connect,
};
use super::framing::MessageDecoder;
use super::game_detection::{DetectedGame, GameFinder};
use super::passphrase::GameTelemetryPassphrase;
use super::{GrpcConnection, GrpcConnectorState, GrpcTimings};
use crate::channel::ObservedGrpcFrame;
use crate::protocol::{GrpcFrame, IsoDateTime};

const TELEMETRY_STREAM_PATH: &str = "/sc.game.telemetry.v1.GameTelemetryService/TelemetryStream";

/// The passphrase of the runtime. None: the owner did not give one. Each
/// send, also of the same value, starts a new try at once.
pub(crate) type PassphraseReceiver = watch::Receiver<Option<GameTelemetryPassphrase>>;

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
}

impl GrpcConnector {
    /// Starts the task on the current tokio runtime
    pub(crate) fn spawn(
        finder: GameFinder,
        timings: GrpcTimings,
        passphrase: PassphraseReceiver,
        output: GrpcConnectorOutput,
    ) -> Self {
        Self {
            _task: AbortOnDrop(tokio::spawn(run(finder, timings, passphrase, output))),
        }
    }
}

enum StreamEnd {
    /// No connection, the game did not accept the call, or the stream ended
    /// before its first valid frame
    NotReached,
    /// The stream ended after one or more valid frames
    Ended,
    /// The framing of a message is not valid: a compressed message, or a
    /// message above 1 MiB (see `framing.rs`)
    MessageNotValid,
    /// The game refused the passphrase (`UNAUTHENTICATED`)
    PassphraseWrong,
    /// The game refused the call after a burst of wrong passphrases
    /// (`RESOURCE_EXHAUSTED`)
    Throttled,
    /// The game has no passphrase yet (`UNAVAILABLE`)
    GameWithoutPassphrase,
    /// The runtime sent a passphrase: the connector tries again at once
    PassphraseChanged,
}

/// The end of a stream that the game refused before its first frame
fn refused_end(grpc_status: Option<&str>) -> StreamEnd {
    match grpc_status {
        Some(UNAUTHENTICATED_STATUS) => StreamEnd::PassphraseWrong,
        Some(RESOURCE_EXHAUSTED_STATUS) => StreamEnd::Throttled,
        Some(UNAVAILABLE_STATUS) => StreamEnd::GameWithoutPassphrase,
        _ => StreamEnd::NotReached,
    }
}

/// Publishes a state without a connection. True for a different state.
fn publish(state: &watch::Sender<GrpcConnectorState>, connection: GrpcConnection) -> bool {
    let new_state = GrpcConnectorState {
        connection,
        connected_folder: None,
        connected_address: None,
    };
    state.send_if_modified(|current| {
        let is_changed = *current != new_state;
        *current = new_state;
        is_changed
    })
}

/// A panic of the search gives the default address
async fn find_game(finder: &Arc<GameFinder>) -> DetectedGame {
    let search = Arc::clone(finder);
    tokio::task::spawn_blocking(move || search.find())
        .await
        .unwrap_or_else(|_| {
            tracing::error!("the search of the game stopped with a panic");
            finder.default_game()
        })
}

/// Waits for the next passphrase of the runtime. False when the runtime
/// dropped its sender.
async fn wait_for_passphrase(passphrase: &mut PassphraseReceiver) -> bool {
    passphrase.changed().await.is_ok()
}

/// One try after the start delay of `GrpcTimings`, then the cycle of the
/// tries: the delay before each try doubles up to its maximum. The end of a
/// connection starts the cycle again. Only a message whose framing is not
/// valid ends the task.
///
/// The connector does not try without a passphrase, and after a refused
/// passphrase it does not try the same passphrase again: it waits for the
/// next passphrase of the runtime. A new passphrase starts a try at once,
/// also during a wait of the cycle or during an open stream. After a
/// refused passphrase and after a refusal for a burst of wrong passphrases,
/// the next call waits for the gap of `GrpcTimings`.
async fn run(
    finder: GameFinder,
    timings: GrpcTimings,
    mut passphrase: PassphraseReceiver,
    output: GrpcConnectorOutput,
) {
    let finder = Arc::new(finder);
    let state = &output.state;
    publish(state, GrpcConnection::Connecting);
    let mut delay = timings.start_delay;
    // The tries of the cycle that started
    let mut cycle_attempt_count = 0;
    let mut next_call_at = Instant::now();

    loop {
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            is_running = wait_for_passphrase(&mut passphrase) => {
                if !is_running {
                    return;
                }
                cycle_attempt_count = 0;
            }
        }
        tokio::time::sleep_until(next_call_at).await;

        let Some(current_passphrase) = passphrase.borrow_and_update().clone() else {
            publish(state, GrpcConnection::PassphraseMissing);
            if !wait_for_passphrase(&mut passphrase).await {
                return;
            }
            delay = Duration::ZERO;
            cycle_attempt_count = 0;
            continue;
        };
        let game = find_game(&finder).await;
        let end = read_stream(
            &game,
            &current_passphrase,
            &timings,
            &output,
            &mut passphrase,
        )
        .await;
        if state.is_closed() || output.frames.is_closed() {
            return;
        }

        match end {
            StreamEnd::MessageNotValid => {
                publish(state, GrpcConnection::MessageNotValid);
                return;
            }
            StreamEnd::PassphraseWrong => {
                tracing::info!("the game refused the passphrase of Game Telemetry");
                next_call_at = Instant::now() + timings.passphrase_retry_gap;
                publish(state, GrpcConnection::PassphraseWrong);
                if !wait_for_passphrase(&mut passphrase).await {
                    return;
                }
                delay = Duration::ZERO;
                cycle_attempt_count = 0;
                continue;
            }
            StreamEnd::PassphraseChanged => {
                publish(state, GrpcConnection::Connecting);
                delay = Duration::ZERO;
                cycle_attempt_count = 0;
                continue;
            }
            StreamEnd::Throttled => {
                tracing::debug!("the game refused the call after a burst of wrong passphrases");
                next_call_at = Instant::now() + timings.passphrase_retry_gap;
                delay = Duration::ZERO;
                continue;
            }
            StreamEnd::NotReached => {
                if publish(state, GrpcConnection::GameNotFound) {
                    tracing::info!("the gRPC connector does not reach the game");
                }
            }
            StreamEnd::GameWithoutPassphrase => {
                if publish(state, GrpcConnection::GameWithoutPassphrase) {
                    tracing::info!("the game has no passphrase of Game Telemetry yet");
                }
            }
            StreamEnd::Ended => {
                cycle_attempt_count = 0;
                tracing::info!("the stream of the gRPC interface of the game ended");
                publish(state, GrpcConnection::GameNotFound);
            }
        }
        delay = timings.attempt_delay(cycle_attempt_count);
        cycle_attempt_count += 1;
    }
}

async fn open_stream(
    game: &DetectedGame,
    passphrase: &GameTelemetryPassphrase,
) -> Result<OpenCall, CallError> {
    let connection = connect(game.address).await?;
    // The request message is empty
    call(connection, TELEMETRY_STREAM_PATH, passphrase, &[]).await
}

/// The data of the stream, or the end of the stream
enum StreamData {
    Chunk(bytes::Bytes),
    End(Option<StreamEnd>),
}

async fn read_stream(
    game: &DetectedGame,
    passphrase: &GameTelemetryPassphrase,
    timings: &GrpcTimings,
    output: &GrpcConnectorOutput,
    passphrase_changes: &mut PassphraseReceiver,
) -> StreamEnd {
    let open = tokio::select! {
        open = tokio::time::timeout(timings.connect_timeout, open_stream(game, passphrase)) => open,
        Ok(()) = passphrase_changes.changed() => return StreamEnd::PassphraseChanged,
    };
    let mut stream = match open {
        Ok(Ok(stream)) => stream,
        Ok(Err(error)) => {
            tracing::debug!(%error, "the gRPC connector did not open the stream");
            return refused_end(error.refused_grpc_status());
        }
        Err(_) => return StreamEnd::NotReached,
    };
    let context = Arc::new(game.context.clone());
    // The connector is connected to the game only with the first valid
    // message
    let mut has_frames = false;
    let mut decoder = MessageDecoder::default();
    let end = loop {
        let data = tokio::select! {
            data = tokio::time::timeout(timings.idle_timeout, stream.body.data()) => match data {
                Ok(Some(Ok(chunk))) => StreamData::Chunk(chunk),
                Ok(Some(Err(error))) => {
                    tracing::debug!(%error, "the stream of the gRPC interface failed");
                    StreamData::End(None)
                }
                Ok(None) => match stream.body.trailers().await {
                    Ok(Some(trailers)) => {
                        let grpc_status = super::call::grpc_status(&trailers);
                        tracing::info!(grpc_status, "the game ended the stream");
                        StreamData::End(match grpc_status {
                            Some(UNAUTHENTICATED_STATUS) => Some(StreamEnd::PassphraseWrong),
                            _ if !has_frames => Some(refused_end(grpc_status)),
                            _ => None,
                        })
                    }
                    _ => StreamData::End(None),
                },
                Err(_) => {
                    tracing::info!("the stream of the gRPC interface sent no data in time");
                    StreamData::End(None)
                }
            },
            Ok(()) = passphrase_changes.changed() => {
                StreamData::End(Some(StreamEnd::PassphraseChanged))
            }
        };
        let chunk = match data {
            StreamData::Chunk(chunk) => chunk,
            StreamData::End(end) => break end,
        };
        // The game sends the next data only after the client releases the
        // window of the flow control
        let _ = stream.body.flow_control().release_capacity(chunk.len());
        // The connector does not decode the frames, thus not the time of the
        // game in their header (`game_time_unix_ms`)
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
                    current.connected_folder = game.environment_folder.clone();
                    current.connected_address = Some(game.address);
                });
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
    use crate::grpc::{
        DEFAULT_GAME_GRPC_ADDRESS, GameFinder, GameTelemetryPassphrase, GrpcConnectorState,
        GrpcTimings,
    };
    use crate::log_file::LogFileHeaderRule;

    /// A smoke test against the running game on the default port, also from
    /// WSL2. It tells no value of the game. The environment variable
    /// `SAM_GAME_TELEMETRY_PASSPHRASE` gives the passphrase of the settings of
    /// the game.
    #[tokio::test]
    #[ignore = "needs the running game with Game Telemetry"]
    async fn reads_the_frames_of_the_running_game() {
        let passphrase = std::env::var("SAM_GAME_TELEMETRY_PASSPHRASE")
            .expect("the passphrase in SAM_GAME_TELEMETRY_PASSPHRASE");
        let passphrase = GameTelemetryPassphrase::parse(&passphrase).expect("a valid passphrase");
        let (_passphrase_sender, passphrase) = watch::channel(Some(passphrase));
        let (state, _state) = watch::channel(GrpcConnectorState::default());
        let (frames, mut frame_receiver) = mpsc::channel(1);
        let finder = GameFinder {
            installation_folder: None,
            default_address: DEFAULT_GAME_GRPC_ADDRESS,
            header_rule: LogFileHeaderRule::load().expect("the header rule"),
        };
        let output = GrpcConnectorOutput { state, frames };
        let _connector = GrpcConnector::spawn(finder, GrpcTimings::new(), passphrase, output);

        let frame = tokio::time::timeout(Duration::from_secs(10), frame_receiver.recv())
            .await
            .expect("a frame within 10 seconds")
            .expect("the connector runs");
        assert!(!frame.frame.bytes.is_empty());
    }
}
