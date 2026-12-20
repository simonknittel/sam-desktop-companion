//! The runtime of the desktop companion: the orchestration of the log file
//! connector, the gRPC connector, the local access layer and the channel
//! client. It ports
//! `BrowserRuntime` of SAM
//! (`packages/remote-control-program-runtime/src/browserRuntime/`) without
//! the parts that only a browser has: the election of the tab, the
//! BroadcastChannel and the permission of the folder handle.
//!
//! # Interface for the program
//!
//! - `RuntimeHandle::spawn` starts the runtime task on the current tokio
//!   runtime.
//! - `RuntimeHandle::snapshot` gives a `watch` receiver of
//!   [`RuntimeSnapshot`], the state that the UI shows.
//! - `RuntimeHandle::send` sends a [`RuntimeCommand`]. It does not block and
//!   does not need tokio, thus the UI thread can call it.
//! - `RuntimeHandle::quit` ends the runtime and waits until the runtime
//!   task and its connection to SAM ended.
//!
//! The program keeps the installation folder in its own settings
//! (`Settings::installation_folder`): it gives the folder in
//! [`RuntimeConfiguration::installation_folder`], and sends
//! `RuntimeCommand::SelectInstallationFolder` for a different folder. The
//! runtime connects to SAM and runs the gRPC connector from its start, also
//! without a folder, until a different folder or the quit. A different
//! folder starts both again. The runtime reads the log files as soon as it
//! has a folder. The gRPC connector finds the game in the folder.
//!
//! The program keeps the passphrase of Game Telemetry in the credential
//! store: it gives the passphrase in
//! [`RuntimeConfiguration::game_telemetry_passphrase`], and sends
//! `RuntimeCommand::SetGameTelemetryPassphrase` for a new one. The runtime
//! applies the action requests of SAM (protocol 6) through the gRPC
//! connector while the switch of the game actions is on, and writes each
//! request with its result into the local action log (`action_log`).

mod action_log;
mod actions;
mod commands;
mod entry_store;
mod folder_read;
mod labels;
mod outbox;
mod snapshot;
mod task;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, watch};

pub use commands::{OlderEntriesRequestId, RuntimeCommand, organization_day, window_of_days};
pub use snapshot::{
    GrpcConnectorSnapshot, InstallationFolderState, LogEntryTypeCategory, LogEntryTypeRule,
    OlderEntriesError, OlderEntriesState, RuntimeProblem, RuntimeSnapshot, RuntimeStatus,
};

use crate::channel::{ChannelTimings, ConnectionTokenSource};
use crate::grpc::{GameTelemetryPassphrase, GrpcTimings};
use crate::local_access::InvalidCitizenIdError;
use crate::log_file::{DefinitionError, LOG_FOLDER_READ_INTERVAL};
use crate::protocol::{DefinitionsError, RuntimeId, RuntimeVersion, SharedDefinitions};

pub struct RuntimeConfiguration {
    /// The settings folder of the SAM address. The local access layer keeps
    /// its file for the citizen in it, and the runtime writes the local
    /// action log into it.
    pub settings_folder: PathBuf,
    /// The citizen of the login. Each citizen has separate rules.
    pub citizen_id: String,
    pub runtime_id: RuntimeId,
    pub runtime_version: RuntimeVersion,
    /// The installation folder from the settings of the program
    pub installation_folder: Option<PathBuf>,
    /// The gRPC interface of the game when `USER.cfg` of the environment
    /// folder has no valid port: `DEFAULT_GAME_GRPC_ADDRESS` of the module
    /// `grpc`. A test can give a different address.
    pub default_grpc_address: SocketAddr,
    /// The passphrase of Game Telemetry from the credential store. None:
    /// the gRPC connector does not try until
    /// `RuntimeCommand::SetGameTelemetryPassphrase`.
    pub game_telemetry_passphrase: Option<GameTelemetryPassphrase>,
    /// None: `RuntimeTimings::new` with the limits of the shared definitions
    pub timings: Option<RuntimeTimings>,
}

/// The times of the runtime. `new()` gives the times of the browser runtime
/// and of the protocol. A test can make them shorter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeTimings {
    pub read_interval: Duration,
    pub channel: ChannelTimings,
    pub grpc: GrpcTimings,
}

impl RuntimeTimings {
    pub fn new(definitions: &SharedDefinitions) -> Self {
        Self {
            read_interval: LOG_FOLDER_READ_INTERVAL,
            channel: ChannelTimings::new(definitions),
            grpc: GrpcTimings::new(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeSpawnError {
    #[error("the runtime needs a tokio runtime")]
    NoRuntime,
    #[error(transparent)]
    Definitions(#[from] DefinitionsError),
    #[error(transparent)]
    LogFileRules(#[from] DefinitionError),
    #[error("the labels of the sharing popover are not valid")]
    Labels(#[source] serde_json::Error),
    #[error(transparent)]
    InvalidCitizenId(#[from] InvalidCitizenIdError),
}

/// The runtime task does not run any more
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the runtime task does not run")]
pub struct RuntimeStoppedError;

/// The handle of the runtime task. When the last copy of the handle is
/// dropped, the runtime quits like after `RuntimeHandle::quit`.
#[derive(Clone)]
pub struct RuntimeHandle {
    commands: mpsc::UnboundedSender<RuntimeCommand>,
    snapshot: watch::Receiver<RuntimeSnapshot>,
}

impl RuntimeHandle {
    /// Starts the runtime task and its channel task on the current tokio
    /// runtime. It loads the local access layer of the citizen, and checks
    /// the installation folder of the configuration. It blocks the thread
    /// for these reads.
    pub fn spawn<Source: ConnectionTokenSource>(
        configuration: RuntimeConfiguration,
        token_source: Source,
    ) -> Result<Self, RuntimeSpawnError> {
        let (commands, snapshot) = task::spawn(configuration, token_source)?;
        Ok(Self { commands, snapshot })
    }

    /// A receiver of the snapshot. `changed()` tells about each new snapshot.
    pub fn snapshot(&self) -> watch::Receiver<RuntimeSnapshot> {
        self.snapshot.clone()
    }

    /// The runtime handles the commands in their order
    pub fn send(&self, command: RuntimeCommand) -> Result<(), RuntimeStoppedError> {
        self.commands.send(command).map_err(|_| RuntimeStoppedError)
    }

    /// Ends the runtime, and waits until the runtime task and its connection
    /// to SAM ended. Call it before the program exits.
    pub async fn quit(&self) {
        let mut snapshot = self.snapshot.clone();
        if self.send(RuntimeCommand::Quit).is_err() {
            return;
        }
        // The task drops the sender of the snapshot at its end
        while snapshot.changed().await.is_ok() {}
    }
}

/// A panic while the lock was held does not stop the runtime. The layer
/// keeps each change complete or undone, thus its values stay valid.
fn lock<Value>(mutex: &Mutex<Value>) -> MutexGuard<'_, Value> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
