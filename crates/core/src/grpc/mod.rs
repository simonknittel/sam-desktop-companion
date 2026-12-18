//! The gRPC connector: reads `TelemetryStream` of the local gRPC interface of
//! the game client ("Game Telemetry", see
//! `docs/architecture/remote-control-program/grpc-interface.md` of SAM), and
//! gives each message without a change as a frame, with the game of the
//! connection. The runtime gives the frames to the channel, and SAM decodes
//! them. Before each try, the connector finds the game in the installation
//! folder (`game_detection`), with the port of `USER.cfg` of the environment
//! folder (`user_configuration`). Each call sends the passphrase of the
//! owner (`passphrase`). The runtime applies the game actions with
//! `TriggerGameAction` (`trigger`).

mod call;
mod connector;
mod framing;
mod game_detection;
mod passphrase;
mod trigger;
mod user_configuration;

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::time::Duration;

pub(crate) use connector::{GrpcConnector, GrpcConnectorOutput};
pub(crate) use game_detection::GameFinder;
pub use passphrase::{GameTelemetryPassphrase, PassphraseNotValidError};
pub(crate) use trigger::{TriggerOutcome, trigger_game_action};
pub(crate) use user_configuration::DEFAULT_GAME_GRPC_PORT;

/// The address of the gRPC interface of the game when `USER.cfg` of the
/// environment folder has no valid port
pub const DEFAULT_GAME_GRPC_ADDRESS: SocketAddr = SocketAddr::V4(SocketAddrV4::new(
    Ipv4Addr::LOCALHOST,
    DEFAULT_GAME_GRPC_PORT,
));

/// The times of the connector. `new()` gives the times of the program. A
/// test can make them shorter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrpcTimings {
    /// For the connection, the handshake and the answer of the call
    pub connect_timeout: Duration,
    /// For the answer of the game to `TriggerGameAction`, after the send.
    /// Below the maximum time to live of an action request (10 seconds).
    pub action_answer_timeout: Duration,
    /// The longest time without data on an open stream. Then the stream
    /// ended. The recordings have gaps of a maximum of 292 milliseconds
    /// between two frames.
    pub idle_timeout: Duration,
    /// The delay before the first try after the start of the connector
    pub start_delay: Duration,
    /// The delay before the first try of a cycle. A cycle starts after the
    /// first try and at the end of a connection.
    pub first_attempt_delay: Duration,
    /// The delay doubles with each try of a cycle up to this delay
    pub maximum_attempt_delay: Duration,
    /// The minimum time from a refused passphrase (`UNAUTHENTICATED`) or a
    /// refusal for a burst of wrong passphrases (`RESOURCE_EXHAUSTED`) to
    /// the next call. The game refuses each call for up to 1 second after a
    /// burst of wrong passphrases.
    pub passphrase_retry_gap: Duration,
}

impl GrpcTimings {
    pub fn new() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            action_answer_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            start_delay: Duration::from_secs(1),
            // The reconnect backoff of the official SDK (`BACKOFF_MIN` and
            // `BACKOFF_MAX` of `sc-telemetry-client`). The program does not
            // detect the process of the game. Thus it finds a started game
            // at the next try.
            first_attempt_delay: Duration::from_secs(1),
            maximum_attempt_delay: Duration::from_secs(30),
            // `AUTH_RETRY_GAP` of the official SDK
            passphrase_retry_gap: Duration::from_secs(1),
        }
    }

    /// The delay before the try with the index in its cycle (0 is the first
    /// try), without the jitter
    fn base_attempt_delay(&self, index: usize) -> Duration {
        let doublings = u32::try_from(index).unwrap_or(u32::MAX).min(u32::BITS - 1);
        self.first_attempt_delay
            .saturating_mul(2_u32.saturating_pow(doublings))
            .min(self.maximum_attempt_delay)
    }

    /// The delay before the try with the index in its cycle (0 is the first
    /// try), with a random jitter of up to 20 % in each direction, like the
    /// official SDK (`BACKOFF_JITTER`)
    pub(crate) fn attempt_delay(&self, index: usize) -> Duration {
        let base_milliseconds =
            u64::try_from(self.base_attempt_delay(index).as_millis()).unwrap_or(u64::MAX);
        let jitter_milliseconds = base_milliseconds / 5;
        Duration::from_millis(
            (base_milliseconds - jitter_milliseconds)
                .saturating_add(fastrand::u64(0..=jitter_milliseconds.saturating_mul(2))),
        )
    }
}

impl Default for GrpcTimings {
    fn default() -> Self {
        Self::new()
    }
}

/// The connection of the connector to the game
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GrpcConnection {
    /// The runtime did not start the connector yet
    #[default]
    Stopped,
    /// The first try after the start of the connector or after a new
    /// passphrase
    Connecting,
    /// The game sends valid messages
    Connected,
    /// The game does not run, or Game Telemetry is off in the settings of
    /// the game. The connector tries again in its cycle (see
    /// `GrpcTimings`).
    GameNotFound,
    /// The game has no passphrase yet (`UNAVAILABLE`). The connector tries
    /// again in its cycle.
    GameWithoutPassphrase,
    /// The owner did not give the passphrase. The connector does not try
    /// until the passphrase arrives.
    PassphraseMissing,
    /// The game refused the passphrase (`UNAUTHENTICATED`), for example
    /// after "New Game Telemetry Passphrase" in the settings of the game.
    /// The connector does not try the same passphrase again: it waits for
    /// the next passphrase of the owner.
    PassphraseWrong,
    /// The framing of a message of the game is not valid: a compressed
    /// message or a message above the size limit of the framing, for example
    /// after an update of the game. The connector stopped until the next
    /// start of the runtime.
    MessageNotValid,
    /// The connector stopped without a reason, for example after a panic. It
    /// stays stopped until the next start of the runtime.
    Failed,
}

/// What the connector task publishes
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GrpcConnectorState {
    pub(crate) connection: GrpcConnection,
    /// The environment folder of the game of the connection. None while the
    /// connector is not connected, or without an environment folder with
    /// `Game.log`. It contains the name of the user: do not write it into a
    /// log.
    pub(crate) connected_folder: Option<PathBuf>,
    /// The address of the gRPC interface of the game of the connection, for
    /// `TriggerGameAction`. None while the connector is not connected.
    pub(crate) connected_address: Option<SocketAddr>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::GrpcTimings;

    #[test]
    fn a_cycle_doubles_the_delay_from_1_to_30_seconds_with_a_jitter_of_20_percent() {
        let timings = GrpcTimings::new();
        assert_eq!(timings.start_delay, Duration::from_secs(1));
        let base_delays: Vec<Duration> = (0..8)
            .map(|index| timings.base_attempt_delay(index))
            .collect();
        assert_eq!(
            base_delays,
            [1, 2, 4, 8, 16, 30, 30, 30].map(Duration::from_secs)
        );
        assert_eq!(
            timings.base_attempt_delay(usize::MAX),
            Duration::from_secs(30)
        );
        for index in 0..8 {
            let base_delay = timings.base_attempt_delay(index);
            for _ in 0..64 {
                let delay = timings.attempt_delay(index);
                assert!(delay >= base_delay * 4 / 5, "{delay:?}");
                assert!(delay <= base_delay * 6 / 5, "{delay:?}");
            }
        }
    }
}
