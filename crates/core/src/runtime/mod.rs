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
//! The program keeps the log folder and the running state in its own
//! settings: it gives the folder in [`RuntimeConfiguration::log_folder`], and
//! after a quit it sends `RuntimeCommand::Start` at the next start of the
//! program when the snapshot showed a running runtime at the quit. The
//! snapshot tells a new folder after `RuntimeCommand::SelectLogFolder`.

mod commands;
mod entry_store;
mod outbox;
mod snapshot;

use std::path::PathBuf;
use std::time::Duration;

pub use commands::{OlderEntriesRequestId, RuntimeCommand, window_of_local_days};
pub use snapshot::{
    LogEntryTypeCategory, LogEntryTypeRule, LogFolderState, OlderEntriesError, OlderEntriesState,
    RuntimeProblem, RuntimeSnapshot, RuntimeStatus, UploadSummary,
};

use crate::channel::ChannelTimings;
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
    /// The log folder from the settings of the program
    pub log_folder: Option<PathBuf>,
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
