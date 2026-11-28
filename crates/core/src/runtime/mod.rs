//! The runtime of the desktop companion: the orchestration of the log file
//! connector, the local access layer and the channel client. It ports
//! `BrowserRuntime` of SAM
//! (`packages/remote-control-program-runtime/src/browserRuntime/`) without
//! the parts that only a browser has: the election of the tab, the
//! BroadcastChannel and the permission of the folder handle.
//!
//! # Interface for the program
//!
//! - `RuntimeHandle::spawn` starts the runtime task on the current tokio
//!   runtime. The runtime is stopped until `RuntimeCommand::Start`.
//! - `RuntimeHandle::snapshot` gives a `watch` receiver of
//!   [`RuntimeSnapshot`], the state that the UI shows.
//! - `RuntimeHandle::send` sends a [`RuntimeCommand`]. It does not block and
//!   does not need tokio, thus the UI thread can call it.
//! - `RuntimeHandle::quit` ends the reading with `ReadingEnd::Quit` and
//!   waits until the runtime wrote its last values.
//!
//! The program keeps the installation folder and the running state in its
//! own settings (`Settings::installation_folder` and
//! `Settings::is_runtime_started`): it gives the folder in
//! [`RuntimeConfiguration::installation_folder`], sends
//! `RuntimeCommand::SelectInstallationFolder` for a different folder, and
//! sends `RuntimeCommand::Start` after the spawn when the owner started the
//! runtime and did not stop it.

mod commands;
mod entry_store;
mod folder_read;
mod labels;
mod outbox;
mod snapshot;
mod task;

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::{mpsc, watch};

pub use commands::{OlderEntriesRequestId, RuntimeCommand, window_of_local_days};
pub use snapshot::{
    InstallationFolderState, LogEntryTypeCategory, LogEntryTypeRule, OlderEntriesError,
    OlderEntriesState, RuntimeProblem, RuntimeSnapshot, RuntimeStatus, UploadSummary,
};

use crate::channel::{ChannelTimings, ConnectionTokenSource};
use crate::local_access::{InvalidCitizenIdError, LIVE_PERIOD_HEARTBEAT_INTERVAL};
use crate::log_file::{DefinitionError, LOG_FOLDER_READ_INTERVAL};
use crate::protocol::{DefinitionsError, RelayLimits, RuntimeId, RuntimeVersion};

/// `RELAY_CHECK_RETRY_DELAY_MILLISECONDS` of the browser runtime
const RELAY_CHECK_RETRY_DELAY: Duration = Duration::from_secs(60);

/// The browser runtime waits 30 seconds for each page of the keys. This
/// limit is for all pages of one request: it covers a reconnect after a short
/// loss of the connection (approximately 16 seconds) and the pages at the
/// rate of the relay service.
const KEY_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

pub struct RuntimeConfiguration {
    /// The settings folder of the SAM address. The local access layer keeps
    /// its file for the citizen in it.
    pub settings_folder: PathBuf,
    /// The citizen of the login. Each citizen has separate rules and live
    /// periods.
    pub citizen_id: String,
    pub runtime_id: RuntimeId,
    pub runtime_version: RuntimeVersion,
    /// The installation folder from the settings of the program
    pub installation_folder: Option<PathBuf>,
    /// None: `RuntimeTimings::new` with the limits of the shared definitions
    pub timings: Option<RuntimeTimings>,
}

/// The times of the runtime. `new()` gives the times of the browser runtime
/// and of the protocol. A test can make them shorter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeTimings {
    pub read_interval: Duration,
    pub heartbeat_interval: Duration,
    /// After a failed check of the keys of the relay service for the upload
    /// after a start. The runtime tries again at the next read after this
    /// delay.
    pub relay_check_retry_delay: Duration,
    /// For all pages of one request of the keys of the relay service
    pub key_request_timeout: Duration,
    pub channel: ChannelTimings,
}

impl RuntimeTimings {
    pub fn new(relay_limits: &RelayLimits) -> Self {
        Self {
            read_interval: LOG_FOLDER_READ_INTERVAL,
            heartbeat_interval: LIVE_PERIOD_HEARTBEAT_INTERVAL,
            relay_check_retry_delay: RELAY_CHECK_RETRY_DELAY,
            key_request_timeout: KEY_REQUEST_TIMEOUT,
            channel: ChannelTimings::new(relay_limits),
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
    #[error("the labels of the log entry types are not valid")]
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
    /// the installation folder of the configuration. The runtime is stopped
    /// until `RuntimeCommand::Start`.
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

    /// Ends the reading with `ReadingEnd::Quit`, and waits until the runtime
    /// task ended. Call it before the program exits: a next start within 30
    /// seconds then continues the live period.
    pub async fn quit(&self) {
        let mut snapshot = self.snapshot.clone();
        if self.send(RuntimeCommand::Quit).is_err() {
            return;
        }
        // The task drops the sender of the snapshot at its end
        while snapshot.changed().await.is_ok() {}
    }
}

/// A panic while the lock was held does not stop the runtime. The layer and
/// the reader keep each change complete or undone, thus their values stay
/// valid.
fn lock<Value>(mutex: &Mutex<Value>) -> MutexGuard<'_, Value> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
