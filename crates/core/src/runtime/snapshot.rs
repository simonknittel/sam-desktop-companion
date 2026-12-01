//! The state of the runtime that the UI shows

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};

use super::commands::{OlderEntriesRequestId, UserConfigurationRequestId};
use crate::channel::ChannelState;
use crate::grpc::{DetectedGame, GrpcConnection, UserConfigurationState};
use crate::log_file::EntryWindow;
use crate::protocol::StateCapabilityId;

/// The state that the UI shows. The runtime publishes a new snapshot only
/// when a value changed. Do not write a snapshot into a log: it contains the
/// path of the installation folder, and the path contains the name of the
/// user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeSnapshot {
    pub status: RuntimeStatus,
    /// The last problem that the other fields do not show. None when there
    /// is no problem.
    pub problem: Option<RuntimeProblem>,
    /// The connection to SAM. The status `Ended` with its `close_reason`
    /// tells why nothing goes up, for example `ChannelCloseReason::NoRelay`
    /// or `RelayCloseReason::UpdateNecessary` (the owner must get a new
    /// build). `is_program_turned_off()` tells the switch of the
    /// organization.
    pub channel: ChannelState,
    pub installation_folder: InstallationFolderState,
    /// The rules of the log entry types, in the categories and the order of
    /// the sharing popover
    pub log_entry_types: Vec<LogEntryTypeCategory>,
    pub older_entries: OlderEntriesState,
    /// The oldest session start in the names of the log files, for the date
    /// range of the older entries. None before the first read.
    pub oldest_session_start: Option<DateTime<Utc>>,
    pub grpc: GrpcConnectorSnapshot,
}

/// The gRPC connector. The snapshot contains no value of the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrpcConnectorSnapshot {
    pub connection: GrpcConnection,
    /// The game of the connection. None while the connector is not
    /// connected.
    pub game: Option<DetectedGame>,
    /// The time of the next try while the game is not found
    pub next_attempt_at: Option<DateTime<Utc>>,
    /// `USER.cfg` of each environment folder, sorted by the path of the
    /// folder. Empty without a readable installation folder.
    pub environments: Vec<GrpcEnvironment>,
    /// The result of the last `RuntimeCommand::SetGrpcServer`
    pub user_configuration_write: Option<UserConfigurationWriteResult>,
    /// In the order of the catalog
    pub capabilities: Vec<StateCapabilityRule>,
}

/// One environment folder of the installation folder, for the gRPC server of
/// the game
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrpcEnvironment {
    /// The name of the folder, for example `LIVE`
    pub name: String,
    /// Give it to `RuntimeCommand::SetGrpcServer`
    pub folder: PathBuf,
    pub user_configuration: UserConfigurationState,
    /// The connector is connected to the game of this folder
    pub is_connected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserConfigurationWriteResult {
    pub request_id: UserConfigurationRequestId,
    pub write: UserConfigurationWrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserConfigurationWrite {
    /// The file has the requested lines: the program wrote them, or they
    /// were there. The game reads them at its next start.
    Done,
    /// The program cannot change the file safely, or it is larger than
    /// 1 MiB (see the module `user_configuration` of the module `grpc`)
    NotChangeable,
    /// The diagnostics log tells the kind of the error
    Failed,
}

/// The rule of one state capability
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StateCapabilityRule {
    /// Give it to `RuntimeCommand::SetStateCapability`
    pub capability_id: StateCapabilityId,
    /// German, like the sharing popover
    pub title: String,
    pub is_on: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeStatus {
    /// The runtime does not read the log files: it has no installation
    /// folder, or it quit. Without an installation folder, the runtime still
    /// connects to SAM and runs the gRPC connector.
    Stopped,
    /// The runtime runs, but its first read of the log files is not complete
    /// yet. The first read takes the files that can hold lines since the
    /// start, with the margin of one day of the file selection.
    Starting,
    /// The runtime reads the log files live
    Reading,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeProblem {
    /// The file of the local access layer was not readable or not valid at
    /// the start of the program. All types and all state capabilities are
    /// off. The next change of a rule replaces the file.
    LocalAccessNotLoaded,
    /// A write of the file of the local access layer failed. The rules went
    /// back to their default: all types and all state capabilities are off.
    LocalAccessNotSaved,
}

/// The installation folder of Star Citizen, for example
/// `…\Roberts Space Industries\StarCitizen`
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallationFolderState {
    NotSelected,
    /// The last check or read of the folder had no error
    Readable {
        path: PathBuf,
        /// The environment folders that the runtime reads, for example
        /// `StarCitizen\LIVE` and `StarCitizen\PTU`, sorted by their path
        environment_folders: Vec<PathBuf>,
        /// `Game.log` and the files in `logbackups/` of all environment
        /// folders. 0 before the first start of the game.
        log_file_count: usize,
    },
    /// The folder is missing or the program cannot read it. A running
    /// runtime tries again at each read.
    NotReadable {
        path: PathBuf,
    },
}

impl InstallationFolderState {
    pub fn path(&self) -> Option<&PathBuf> {
        match self {
            Self::NotSelected => None,
            Self::Readable { path, .. } | Self::NotReadable { path } => Some(path),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntryTypeCategory {
    pub id: String,
    /// German, like the sharing popover
    pub title: String,
    pub types: Vec<LogEntryTypeRule>,
}

/// The rule of one type. All versions of a type have one rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntryTypeRule {
    /// The newest version of the type. Give it to
    /// `RuntimeCommand::SetLogEntryTypes`.
    pub entry_type: String,
    /// The oldest version of the type: the key of
    /// `OlderEntriesState::WaitingForConfirmation::counts_by_type`
    pub oldest_type: String,
    /// German, like the sharing popover
    pub title: String,
    pub is_on: bool,
}

/// The request for older entries (decision 27): the owner selects a date
/// range, the runtime counts the entries that SAM does not have, and uploads
/// them only after the confirmation of the owner. One request at a time: a
/// new request replaces the previous one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum OlderEntriesState {
    #[default]
    Idle,
    /// The runtime reads the log files of the window and asks the relay
    /// service for the keys of the entries that it has
    Counting {
        request_id: OlderEntriesRequestId,
        window: EntryWindow,
    },
    /// Send `RuntimeCommand::ConfirmOlderEntries` with the id to upload the
    /// entries, or `RuntimeCommand::CancelOlderEntries`
    WaitingForConfirmation {
        request_id: OlderEntriesRequestId,
        window: EntryWindow,
        /// The entries of the types that are on now. A type that the owner
        /// turns off after the count does not go up. A type that the owner
        /// turns on after the count needs a new count.
        entry_count: usize,
        /// The counted entries by the oldest version of their type, also of
        /// the types that are off now
        counts_by_type: BTreeMap<String, usize>,
    },
    /// The channel uploads the entries in batches at the rate of the relay
    /// service. A stop drops the entries that did not go up yet: then the
    /// upload is `Done`.
    Uploading {
        request_id: OlderEntriesRequestId,
        entry_count: usize,
        uploaded_count: usize,
    },
    /// `uploaded_count` is less than `entry_count` when entries did not go
    /// up, for example after a cancel, after a stop, after the owner turned
    /// their type off, after the switch of the organization, or after the
    /// end of the connection
    Done {
        request_id: OlderEntriesRequestId,
        entry_count: usize,
        uploaded_count: usize,
    },
    Failed {
        request_id: OlderEntriesRequestId,
        error: OlderEntriesError,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OlderEntriesError {
    /// The runtime does not read the log files: it has no installation
    /// folder, or it quit
    NotRunning,
    /// The connection to SAM ended: no relay service, a refused token or an
    /// ended login (see `RuntimeSnapshot::channel`)
    RelayNotAvailable,
    /// The read of the installation folder failed. A log file that cannot be
    /// read does not stop the count: the count takes the other files.
    ReadFailed,
    /// The entries of the window are above the limit of the memory, thus the
    /// count would miss the oldest ones. A shorter window can work.
    TooManyEntries,
    /// SAM did not tell which entries it has, for example without a
    /// connection
    RelayCheckFailed,
    /// A different installation folder ended the request before the
    /// confirmation
    Expired,
}
