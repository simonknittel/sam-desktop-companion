//! The gRPC connector: reads `TelemetryStream` of the local gRPC interface of
//! the game client (see `docs/remote-control-program/grpc-interface.md` of
//! SAM), and maps each frame to the values of `player_vitals`, `ship_status`
//! and `wallet_balance`. The runtime gives the values to the local access
//! layer and to the channel. Before each try, the connector finds the game
//! in the installation folder (`game_detection`). `USER.cfg` of each
//! environment folder turns on the gRPC server of the game
//! (`user_configuration`).

mod connector;
mod framing;
mod game_detection;
mod mapping;
mod telemetry;
mod user_configuration;

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};

pub(crate) use connector::GrpcConnector;
pub use game_detection::DetectedGame;
pub(crate) use game_detection::GameFinder;
pub(crate) use user_configuration::{
    DEFAULT_GAME_GRPC_PORT, EnvironmentUserConfiguration, UserConfigurationChange,
    check_environment_folders, enable_grpc_server,
};
pub use user_configuration::{GrpcServerLines, PortLine, SwitchLine, UserConfigurationState};

use crate::protocol::{IsoDateTime, StateValue};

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
    /// The longest time without data on an open stream. Then the stream
    /// ended. The recordings have gaps of a maximum of 292 milliseconds
    /// between two frames.
    pub idle_timeout: Duration,
    /// The delays before the fast tries of a cycle. A cycle starts at the
    /// start of the connector, at the end of a connection and after
    /// `GrpcConnector::connect_now`.
    pub fast_attempt_delays: Vec<Duration>,
    /// The delay before each later try of a cycle
    pub slow_attempt_delay: Duration,
}

impl GrpcTimings {
    pub fn new() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            fast_attempt_delays: vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ],
            // The program does not detect the process of the game. Thus it
            // finds a started game at the next try, or at once with "Jetzt
            // verbinden".
            slow_attempt_delay: Duration::from_secs(5 * 60),
        }
    }

    /// The delay before the try with the index in its cycle (0 is the first
    /// try): the fast delays, then the slow delay
    pub(crate) fn attempt_delay(&self, index: usize) -> Duration {
        self.fast_attempt_delays
            .get(index)
            .copied()
            .unwrap_or(self.slow_attempt_delay)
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
    /// The connector does not run, because the runtime does not run
    #[default]
    Stopped,
    /// The first try of a cycle after the start, or after "connect now"
    Connecting,
    /// The game sends valid frames
    Connected,
    /// The game does not run, or its gRPC interface is off (`USER.cfg`). The
    /// connector tries again at `GrpcConnectorState::next_attempt_at`.
    GameNotFound,
    /// A message of the game does not match the definitions of this program,
    /// for example after an update of the game. The connector stopped until
    /// the next start of the runtime.
    MessageNotValid,
    /// The connector stopped without a reason, for example after a panic. It
    /// stays stopped until the next start of the runtime.
    Failed,
}

/// What the connector task publishes
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct GrpcConnectorState {
    pub(crate) connection: GrpcConnection,
    /// The game of the connection. None while the connector is not
    /// connected.
    pub(crate) game: Option<DetectedGame>,
    /// The time of the next try while the game is not found. During a
    /// later try of a cycle, it stays at the time of this try.
    pub(crate) next_attempt_at: Option<DateTime<Utc>>,
    /// The values of the newest frame. None while the connector is not
    /// connected.
    pub(crate) observation: Option<Arc<GrpcObservation>>,
}

#[derive(Debug, PartialEq)]
pub(crate) struct GrpcObservation {
    /// The time when the frame arrived: the frames contain no time
    pub(crate) observed_at: IsoDateTime,
    /// The values in the ranges of their schemas, a maximum of one for each
    /// capability
    pub(crate) values: Vec<StateValue>,
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::GrpcTimings;

    #[test]
    fn a_cycle_has_three_fast_tries_and_then_one_try_every_5_minutes() {
        let timings = GrpcTimings::new();
        let delays: Vec<Duration> = (0..6).map(|index| timings.attempt_delay(index)).collect();
        assert_eq!(delays, [1, 2, 4, 300, 300, 300].map(Duration::from_secs));
    }
}
