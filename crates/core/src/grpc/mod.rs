//! The gRPC connector: reads `TelemetryStream` of the local gRPC interface of
//! the game client (see `docs/remote-control-program/grpc-interface.md` of
//! SAM), and maps each frame to the values of `player_vitals`, `ship_status`
//! and `wallet_balance`. The runtime gives the values to the local access
//! layer and to the channel.

mod connector;
mod framing;
mod game_detection;
mod mapping;
mod telemetry;
mod user_configuration;

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

pub(crate) use connector::GrpcConnector;
pub use game_detection::DetectedGame;
pub(crate) use game_detection::GameFinder;
pub use user_configuration::{GrpcServerLines, PortLine, SwitchLine, UserConfigurationState};
pub(crate) use user_configuration::{
    DEFAULT_GAME_GRPC_PORT, EnvironmentUserConfiguration, UserConfigurationChange,
    check_environment_folders, enable_grpc_server,
};

use crate::protocol::{IsoDateTime, StateValue};

/// The port of `grpc.client.server.port` in `USER.cfg` of the game
pub const GAME_GRPC_ADDRESS: SocketAddr =
    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 2942));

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
    /// The upper limit of the delay before the first new attempt to connect
    pub first_reconnect_delay: Duration,
    /// The upper limit doubles with each failed attempt up to this delay
    pub maximum_reconnect_delay: Duration,
}

impl GrpcTimings {
    pub fn new() -> Self {
        Self {
            connect_timeout: Duration::from_secs(5),
            idle_timeout: Duration::from_secs(5),
            first_reconnect_delay: Duration::from_secs(1),
            // A refused connection on the own computer costs nearly nothing,
            // thus the connector finds a started game quickly
            maximum_reconnect_delay: Duration::from_secs(10),
        }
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
    /// The first attempt after the start
    Connecting,
    /// The game sends valid frames
    Connected,
    /// The game does not run, or its gRPC interface is off (`USER.cfg`). The
    /// connector tries again with a growing delay.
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
