//! The task of the runtime: the port of `BrowserRuntime` of SAM
//! (`browserRuntime.ts`), as one loop that handles the commands, the channel,
//! the reads and the timers one after the other

use std::collections::{BTreeMap, HashSet};
use std::future::pending;
use std::io;
use std::net::SocketAddr;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Local, TimeDelta, Utc};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

use super::commands::{OlderEntriesRequestId, RuntimeCommand, UserConfigurationRequestId};
use super::entry_store::OwnEntryStore;
use super::folder_read::{FolderReadOutput, read_installation_folder};
use super::labels::{load_log_entry_type_categories, load_state_capability_rules};
use super::outbox::{ChannelLedger, Outbox, UploadKind};
use super::snapshot::{
    GrpcConnectorSnapshot, GrpcEnvironment, InstallationFolderState, LogEntryTypeCategory,
    OlderEntriesError, OlderEntriesState, RuntimeProblem, RuntimeSnapshot, RuntimeStatus,
    StateCapabilityRule, UserConfigurationWrite, UserConfigurationWriteResult,
};
use super::{RuntimeConfiguration, RuntimeSpawnError, RuntimeTimings, lock};
use crate::channel::{
    ChannelClient, ChannelConfiguration, ChannelEvent, ChannelEvents, ChannelState, ChannelStatus,
    ConnectionTokenSource, FeedEntryKeysQuery, PermittedUploads,
};
use crate::grpc::{
    DetectedGame, EnvironmentUserConfiguration, GameFinder, GrpcConnection, GrpcConnector,
    GrpcConnectorState, GrpcObservation, UserConfigurationChange, check_environment_folders,
    set_grpc_server,
};
use crate::local_access::{LocalAccessLayer, RelayUploadState};
use crate::log_file::{EntryWindow, LogFileReader, LogFileRules, RawMatch, list_log_files};
use crate::protocol::{
    AnnounceContent, AnnouncedCapability, AnnouncedConnector, CapabilityId, CapabilityRule,
    ConnectorId, FeedEntriesContent, FeedEntriesSource, IsoDateTime, LocalAccessLayerSummary,
    LogEntry, ObservedStateValue, SharedDefinitions, StateCapabilityId, StateValuesContent,
};

/// The runtime gives the channel this number of batches at one time (see
/// `Outbox`)
const BATCHES_IN_CHANNEL: usize = 2;

/// The keys of the relay service. None when the check failed.
type RelayKeys = Option<HashSet<String>>;

/// A check of the keys of the relay service through the channel. A drop
/// stops the request.
struct KeyCheck(JoinHandle<RelayKeys>);

impl KeyCheck {
    fn spawn(channel: &ChannelClient, query: FeedEntryKeysQuery) -> Self {
        let channel = channel.clone();
        Self(tokio::spawn(async move {
            let keys = channel.request_feed_entry_keys(query).await.ok()?;
            Some(keys.iter().map(|key| key.as_str().to_owned()).collect())
        }))
    }
}

impl Drop for KeyCheck {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The keys of the relay service from the oldest to the newest entry
/// (`getTimeRange` of SAM). None without entries.
fn create_key_query(entries: &[Arc<RawMatch>]) -> Option<FeedEntryKeysQuery> {
    let oldest = entries.iter().map(|entry| entry.event_at).min()?;
    let newest = entries.iter().map(|entry| entry.event_at).max()?;
    // The end of the window is exclusive
    let end = newest.checked_add_signed(TimeDelta::milliseconds(1))?;
    Some(FeedEntryKeysQuery {
        start: IsoDateTime::from_date_time(oldest)?,
        end: IsoDateTime::from_date_time(end)?,
    })
}

struct ReadJob {
    handle: JoinHandle<FolderRead>,
    /// Stops the read between two files
    stop: Arc<AtomicBool>,
}

struct FolderRead {
    /// A read of a previous folder does not count
    folder_generation: u64,
    /// The request for older entries whose window the read included
    older_request_id: Option<OlderEntriesRequestId>,
    /// The read job gives the reader back
    reader: LogFileReader,
    result: io::Result<FolderReadOutput>,
}

/// The request for older entries, with the values that the snapshot does not
/// show
#[derive(Default)]
enum OlderEntriesStage {
    #[default]
    Idle,
    /// Waits for a complete read that includes the window
    Reading {
        id: OlderEntriesRequestId,
        window: EntryWindow,
    },
    CheckingRelay {
        id: OlderEntriesRequestId,
        window: EntryWindow,
        entries: Vec<Arc<RawMatch>>,
        relay_check: KeyCheck,
    },
    WaitingForConfirmation {
        id: OlderEntriesRequestId,
        window: EntryWindow,
        entries: Vec<Arc<RawMatch>>,
        counts_by_type: BTreeMap<String, usize>,
    },
    Uploading {
        id: OlderEntriesRequestId,
        entry_count: usize,
        uploaded_count: usize,
    },
    Done {
        id: OlderEntriesRequestId,
        entry_count: usize,
        uploaded_count: usize,
    },
    Failed {
        id: OlderEntriesRequestId,
        error: OlderEntriesError,
    },
}

impl OlderEntriesStage {
    fn relay_check(&mut self) -> Option<&mut KeyCheck> {
        match self {
            Self::CheckingRelay { relay_check, .. } => Some(relay_check),
            _ => None,
        }
    }

    /// The request before the confirmation
    fn pending_id(&self) -> Option<OlderEntriesRequestId> {
        match self {
            Self::Reading { id, .. }
            | Self::CheckingRelay { id, .. }
            | Self::WaitingForConfirmation { id, .. } => Some(*id),
            Self::Idle | Self::Uploading { .. } | Self::Done { .. } | Self::Failed { .. } => None,
        }
    }

    fn to_state(&self, layer: &LocalAccessLayer) -> OlderEntriesState {
        match self {
            Self::Idle => OlderEntriesState::Idle,
            Self::Reading { id, window } | Self::CheckingRelay { id, window, .. } => {
                OlderEntriesState::Counting {
                    request_id: *id,
                    window: *window,
                }
            }
            Self::WaitingForConfirmation {
                id,
                window,
                counts_by_type,
                ..
            } => OlderEntriesState::WaitingForConfirmation {
                request_id: *id,
                window: *window,
                entry_count: counts_by_type
                    .iter()
                    .filter(|(rule_type, _)| layer.is_log_entry_type_on(rule_type))
                    .map(|(_, count)| count)
                    .sum(),
                counts_by_type: counts_by_type.clone(),
            },
            Self::Uploading {
                id,
                entry_count,
                uploaded_count,
            } => OlderEntriesState::Uploading {
                request_id: *id,
                entry_count: *entry_count,
                uploaded_count: *uploaded_count,
            },
            Self::Done {
                id,
                entry_count,
                uploaded_count,
            } => OlderEntriesState::Done {
                request_id: *id,
                entry_count: *entry_count,
                uploaded_count: *uploaded_count,
            },
            Self::Failed { id, error } => OlderEntriesState::Failed {
                request_id: *id,
                error: *error,
            },
        }
    }
}

/// The channel asks the local access layer before each send
struct LayerPermittedUploads(Arc<Mutex<LocalAccessLayer>>);

impl PermittedUploads for LayerPermittedUploads {
    fn select_permitted_entries(&self, mut entries: Vec<LogEntry>) -> Vec<LogEntry> {
        let layer = lock(&self.0);
        entries.retain(|entry| layer.permits_upload(&entry.entry_type));
        entries
    }

    fn permits_state(&self, capability_id: StateCapabilityId) -> bool {
        lock(&self.0).permits_state_upload(capability_id)
    }
}

/// The state of the relay service for the local access layer. None: the
/// channel state does not tell it, for example during a reconnect. After the
/// end of the channel, `can_upload()` stops the uploads.
///
/// The switch of the organization stops the uploads. An automatic upload
/// after the program is on again does not send the entries of the time in
/// which it was off (decision 27 of the concept).
fn relay_upload_state(state: &ChannelState) -> Option<RelayUploadState> {
    if state.is_program_turned_off() {
        return Some(RelayUploadState::Stopped);
    }
    (state.status == ChannelStatus::Connected).then_some(RelayUploadState::Accepting)
}

fn check_folder_state(path: PathBuf) -> InstallationFolderState {
    match list_log_files(&path) {
        Ok(listing) => InstallationFolderState::Readable {
            path,
            environment_folders: listing.environment_folders,
            log_file_count: listing.files.len(),
        },
        Err(_) => InstallationFolderState::NotReadable { path },
    }
}

/// A folder on a network drive can block the check for some seconds
async fn check_folder_state_in_background(path: PathBuf) -> InstallationFolderState {
    let checked_path = path.clone();
    tokio::task::spawn_blocking(move || check_folder_state(checked_path))
        .await
        .unwrap_or(InstallationFolderState::NotReadable { path })
}

/// The log file connector can read its interface only when the installation
/// folder is readable and has an environment folder (see "Announcement" of
/// the concept)
fn can_read_interface(folder_state: &InstallationFolderState) -> bool {
    matches!(
        folder_state,
        InstallationFolderState::Readable { environment_folders, .. }
            if !environment_folders.is_empty()
    )
}

/// The connectors that can read their interface now, and the rules of all
/// capabilities. The gRPC connector can read its interface while it is
/// connected to the game.
fn create_announcement(
    definitions: &SharedDefinitions,
    source: &FeedEntriesSource,
    layer: &LocalAccessLayer,
    folder_state: &InstallationFolderState,
    grpc_connection: GrpcConnection,
) -> AnnounceContent {
    let summary = layer.announcement_summary();
    let mut connectors = Vec::new();
    if can_read_interface(folder_state) {
        connectors.push(AnnouncedConnector {
            id: source.connector_id,
            version: source.connector_version,
            capabilities: vec![AnnouncedCapability {
                id: source.capability_id,
                version: source.capability_version,
            }],
        });
    }
    if grpc_connection == GrpcConnection::Connected {
        let connector = definitions.connector(ConnectorId::Grpc);
        connectors.push(AnnouncedConnector {
            id: connector.id,
            version: connector.version,
            capabilities: connector
                .capability_ids
                .iter()
                .map(|&capability_id| AnnouncedCapability {
                    id: capability_id,
                    version: definitions.capability(capability_id).version,
                })
                .collect(),
        });
    }

    let mut capability_rules = vec![CapabilityRule {
        capability_id: source.capability_id,
        is_on: summary.is_on,
        is_filtered: summary.is_filtered,
    }];
    capability_rules.extend(StateCapabilityId::ALL.iter().map(|&capability_id| {
        let summary = layer.state_rule_summary(capability_id);
        CapabilityRule {
            capability_id: capability_id.capability_id(),
            is_on: summary.is_on,
            is_filtered: summary.is_filtered,
        }
    }));

    AnnounceContent {
        connectors,
        local_access_layer: LocalAccessLayerSummary { capability_rules },
    }
}

/// By the oldest version of the type
fn count_by_rule_type(rules: &LogFileRules, entries: &[Arc<RawMatch>]) -> BTreeMap<String, usize> {
    let mut counts_by_type = BTreeMap::new();
    for entry in entries {
        let rule_type = rules
            .oldest_type(&entry.entry_type)
            .unwrap_or(&entry.entry_type);
        *counts_by_type.entry(rule_type.to_owned()).or_insert(0) += 1;
    }
    counts_by_type
}

async fn wait_for_read(read: &mut Option<ReadJob>) -> Result<FolderRead, JoinError> {
    match read {
        Some(read) => (&mut read.handle).await,
        None => pending().await,
    }
}

async fn wait_for_keys(check: Option<&mut KeyCheck>) -> Result<RelayKeys, JoinError> {
    match check {
        Some(check) => (&mut check.0).await,
        None => pending().await,
    }
}

/// True for a new state, false when the connector task ended
async fn wait_for_grpc_state(state: &mut Option<watch::Receiver<GrpcConnectorState>>) -> bool {
    match state {
        Some(state) => state.changed().await.is_ok(),
        None => pending().await,
    }
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => pending().await,
    }
}

enum Event {
    Command(Option<RuntimeCommand>),
    /// False when the channel task does not run any more
    ChannelState(bool),
    Channel(Option<ChannelEvent>),
    Read(Result<FolderRead, JoinError>),
    OlderEntriesKeys(Result<RelayKeys, JoinError>),
    ReadTimer,
    /// False when the connector task ended
    GrpcState(bool),
}

/// Starts the channel task and the runtime task on the current tokio runtime
pub(super) fn spawn<Source: ConnectionTokenSource>(
    configuration: RuntimeConfiguration,
    token_source: Source,
) -> Result<
    (
        mpsc::UnboundedSender<RuntimeCommand>,
        watch::Receiver<RuntimeSnapshot>,
    ),
    RuntimeSpawnError,
> {
    let runtime =
        tokio::runtime::Handle::try_current().map_err(|_| RuntimeSpawnError::NoRuntime)?;
    let definitions = Arc::new(SharedDefinitions::load()?);
    let rules = Arc::new(LogFileRules::load(&definitions)?);
    let type_categories = load_log_entry_type_categories().map_err(RuntimeSpawnError::Labels)?;
    let grpc_capabilities = load_state_capability_rules().map_err(RuntimeSpawnError::Labels)?;
    let (layer, load_problem) = LocalAccessLayer::load(
        &configuration.settings_folder,
        &configuration.citizen_id,
        &rules,
    )?;
    if let Some(problem) = &load_problem {
        // The display of the problem has no value of the file
        tracing::warn!(%problem, "the local access layer was not loaded");
    }
    let layer = Arc::new(Mutex::new(layer));
    let timings = configuration
        .timings
        .unwrap_or_else(|| RuntimeTimings::new(definitions.relay_limits()));
    let folder_state = configuration
        .installation_folder
        .map_or(InstallationFolderState::NotSelected, check_folder_state);

    let log_entries = definitions.capability(CapabilityId::LogEntries);
    let source = FeedEntriesSource {
        capability_id: CapabilityId::LogEntries,
        capability_version: log_entries.version,
        connector_id: ConnectorId::LogFile,
        connector_version: definitions.connector(ConnectorId::LogFile).version,
    };
    let channel_entry_limit =
        BATCHES_IN_CHANNEL * definitions.log_entries_limits().maximum_entries_per_batch;
    let announcement = create_announcement(
        &definitions,
        &source,
        &lock(&layer),
        &folder_state,
        GrpcConnection::Stopped,
    );

    let (channel, channel_events) = ChannelClient::spawn(
        ChannelConfiguration {
            definitions: Arc::clone(&definitions),
            runtime_id: configuration.runtime_id,
            runtime_version: configuration.runtime_version,
            announcement,
            timings: timings.channel.clone(),
            permitted_uploads: Arc::new(LayerPermittedUploads(Arc::clone(&layer))),
        },
        token_source,
    )
    .map_err(|_| RuntimeSpawnError::NoRuntime)?;
    let (commands, command_receiver) = mpsc::unbounded_channel();

    let task = RuntimeTask {
        reader: Some(LogFileReader::new(Arc::clone(&rules))),
        definitions,
        rules,
        timings,
        source,
        channel_entry_limit,
        type_categories,
        layer,
        channel_state_receiver: channel.state(),
        channel,
        channel_events,
        is_channel_running: true,
        commands: command_receiver,
        folder_state,
        folder_generation: 0,
        store: OwnEntryStore::default(),
        oldest_session_start: None,
        is_running: false,
        has_completed_read: false,
        problem: load_problem.map(|_| RuntimeProblem::LocalAccessNotLoaded),
        read: None,
        is_read_requested: false,
        read_at: None,
        channel_state: ChannelState::default(),
        is_relay_welcomed: false,
        outbox: Outbox::default(),
        ledger: ChannelLedger::default(),
        older: OlderEntriesStage::Idle,
        last_older_request_number: 0,
        default_grpc_address: configuration.default_grpc_address,
        grpc_capabilities,
        grpc_connector: None,
        grpc_state: None,
        grpc_connection: GrpcConnection::Stopped,
        grpc_game: None,
        grpc_next_attempt_at: None,
        user_configurations: Vec::new(),
        user_configuration_write: None,
    };
    let (snapshot_sender, snapshot) = watch::channel(task.create_snapshot());
    runtime.spawn(task.run(snapshot_sender));

    Ok((commands, snapshot))
}

struct RuntimeTask {
    definitions: Arc<SharedDefinitions>,
    rules: Arc<LogFileRules>,
    timings: RuntimeTimings,
    source: FeedEntriesSource,
    /// The entries that the runtime gives the channel at one time
    channel_entry_limit: usize,
    /// All types off: the snapshot sets the rules
    type_categories: Vec<LogEntryTypeCategory>,
    /// The channel reads the layer before each send
    layer: Arc<Mutex<LocalAccessLayer>>,
    channel: ChannelClient,
    channel_state_receiver: watch::Receiver<ChannelState>,
    channel_events: ChannelEvents,
    is_channel_running: bool,
    commands: mpsc::UnboundedReceiver<RuntimeCommand>,

    folder_state: InstallationFolderState,
    /// Counts up at each change of the installation folder
    folder_generation: u64,
    /// A new reader for each folder. None while the read job has it.
    reader: Option<LogFileReader>,
    store: OwnEntryStore,
    oldest_session_start: Option<DateTime<Utc>>,

    is_running: bool,
    /// A read of this run read all files of its windows
    has_completed_read: bool,
    problem: Option<RuntimeProblem>,
    read: Option<ReadJob>,
    /// A read starts right after the read in flight
    is_read_requested: bool,
    read_at: Option<Instant>,

    /// The last state that the runtime handled
    channel_state: ChannelState,
    /// The relay service sent the `welcome` in this run
    is_relay_welcomed: bool,
    /// The entries that wait for the connection, only in memory
    outbox: Outbox,
    ledger: ChannelLedger,

    older: OlderEntriesStage,
    last_older_request_number: u64,

    default_grpc_address: SocketAddr,
    /// All off: the snapshot sets the rules
    grpc_capabilities: Vec<StateCapabilityRule>,
    /// Runs while the runtime runs
    grpc_connector: Option<GrpcConnector>,
    grpc_state: Option<watch::Receiver<GrpcConnectorState>>,
    /// The last connection that the runtime handled, with its game and the
    /// time of the next try
    grpc_connection: GrpcConnection,
    grpc_game: Option<DetectedGame>,
    grpc_next_attempt_at: Option<DateTime<Utc>>,
    /// The last check of `USER.cfg` of the environment folders
    user_configurations: Vec<EnvironmentUserConfiguration>,
    /// The result of the last `RuntimeCommand::SetGrpcServer`
    user_configuration_write: Option<UserConfigurationWriteResult>,
}

impl RuntimeTask {
    async fn run(mut self, snapshot: watch::Sender<RuntimeSnapshot>) {
        self.start().await;
        self.publish_snapshot(&snapshot);

        loop {
            let event = tokio::select! {
                command = self.commands.recv() => Event::Command(command),
                changed = self.channel_state_receiver.changed(), if self.is_channel_running => {
                    Event::ChannelState(changed.is_ok())
                }
                event = self.channel_events.recv(), if self.is_channel_running => {
                    Event::Channel(event)
                }
                read = wait_for_read(&mut self.read) => Event::Read(read),
                keys = wait_for_keys(self.older.relay_check()) => Event::OlderEntriesKeys(keys),
                () = sleep_until(self.read_at) => Event::ReadTimer,
                is_running = wait_for_grpc_state(&mut self.grpc_state) => Event::GrpcState(is_running),
            };

            let flow = self.handle_event(event).await;
            self.publish_snapshot(&snapshot);
            if flow.is_break() {
                break;
            }
        }
    }

    async fn handle_event(&mut self, event: Event) -> ControlFlow<()> {
        match event {
            Event::Command(Some(command)) => return self.handle_command(command).await,
            // All handles of the runtime are dropped
            Event::Command(None) => {
                self.stop().await;
                return ControlFlow::Break(());
            }
            Event::ChannelState(true) => {
                let state = *self.channel_state_receiver.borrow_and_update();
                self.handle_channel_state(state).await;
            }
            Event::ChannelState(false) | Event::Channel(None) => self.is_channel_running = false,
            Event::Channel(Some(event)) => self.handle_channel_event(event).await,
            Event::Read(read) => self.handle_read(read).await,
            Event::OlderEntriesKeys(keys) => self.handle_older_entries_keys(keys),
            Event::ReadTimer => self.start_read(),
            Event::GrpcState(true) => self.handle_grpc_state().await,
            Event::GrpcState(false) => self.handle_grpc_end().await,
        }
        ControlFlow::Continue(())
    }

    async fn handle_command(&mut self, command: RuntimeCommand) -> ControlFlow<()> {
        match command {
            RuntimeCommand::SelectInstallationFolder(path) => {
                self.select_installation_folder(path).await;
            }
            RuntimeCommand::SetLogEntryTypes { entry_types, is_on } => {
                self.set_log_entry_types(&entry_types, is_on).await
            }
            RuntimeCommand::SetStateCapability {
                capability_id,
                is_on,
            } => self.set_state_capability(capability_id, is_on).await,
            RuntimeCommand::CheckUserConfigurations => self.check_user_configurations().await,
            RuntimeCommand::SetGrpcServer {
                request_id,
                environment_folder,
                is_on,
            } => {
                self.set_grpc_server(request_id, environment_folder, is_on)
                    .await;
            }
            RuntimeCommand::PrepareOlderEntries(window) => self.prepare_older_entries(window),
            RuntimeCommand::ConfirmOlderEntries(request_id) => {
                self.confirm_older_entries(request_id).await
            }
            RuntimeCommand::CancelOlderEntries => self.cancel_older_entries(),
            RuntimeCommand::Quit => {
                self.stop().await;
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    fn create_snapshot(&self) -> RuntimeSnapshot {
        let layer = lock(&self.layer);
        let is_reading = self.is_running && self.folder_state.path().is_some();
        let status = match (is_reading, self.has_completed_read) {
            (false, _) => RuntimeStatus::Stopped,
            (true, false) => RuntimeStatus::Starting,
            (true, true) => RuntimeStatus::Reading,
        };
        let mut log_entry_types = self.type_categories.clone();
        for rule in log_entry_types
            .iter_mut()
            .flat_map(|category| &mut category.types)
        {
            rule.is_on = layer.is_log_entry_type_on(&rule.entry_type);
        }

        let mut grpc_capabilities = self.grpc_capabilities.clone();
        for rule in &mut grpc_capabilities {
            rule.is_on = layer.is_state_capability_on(rule.capability_id);
        }
        let connected_folder = self
            .grpc_game
            .as_ref()
            .filter(|_| self.grpc_connection == GrpcConnection::Connected)
            .and_then(|game| game.environment_folder.as_ref());

        RuntimeSnapshot {
            status,
            problem: self.problem,
            channel: self.channel_state,
            installation_folder: self.folder_state.clone(),
            log_entry_types,
            older_entries: self.older.to_state(&layer),
            oldest_session_start: self.oldest_session_start,
            grpc: GrpcConnectorSnapshot {
                connection: self.grpc_connection,
                game: self.grpc_game.clone(),
                next_attempt_at: self.grpc_next_attempt_at,
                environments: self
                    .user_configurations
                    .iter()
                    .map(|environment| GrpcEnvironment {
                        name: environment.name.clone(),
                        folder: environment.folder.clone(),
                        user_configuration: environment.state,
                        is_connected: connected_folder == Some(&environment.folder),
                    })
                    .collect(),
                user_configuration_write: self.user_configuration_write,
                capabilities: grpc_capabilities,
            },
        }
    }

    fn publish_snapshot(&self, sender: &watch::Sender<RuntimeSnapshot>) {
        let snapshot = self.create_snapshot();
        sender.send_if_modified(|current| {
            let is_changed = *current != snapshot;
            *current = snapshot;
            is_changed
        });
    }

    /// A failed write sets the problem, a successful write ends it
    fn update_layer(&mut self, change: impl FnOnce(&mut LocalAccessLayer) -> io::Result<()>) {
        let result = change(&mut lock(&self.layer));
        match result {
            Ok(()) if self.problem == Some(RuntimeProblem::LocalAccessNotSaved) => {
                self.problem = None;
            }
            Ok(()) => {}
            Err(error) => {
                if self.problem != Some(RuntimeProblem::LocalAccessNotSaved) {
                    tracing::warn!(kind = ?error.kind(), "the local access layer was not saved");
                }
                self.problem = Some(RuntimeProblem::LocalAccessNotSaved);
            }
        }
    }

    async fn update_announcement(&self) {
        let announcement = create_announcement(
            &self.definitions,
            &self.source,
            &lock(&self.layer),
            &self.folder_state,
            self.grpc_connection,
        );
        // The channel task stops only when the runtime drops its handle
        let _ = self.channel.update_announcement(announcement).await;
    }

    /// The newest state of the channel, also when the runtime did not handle
    /// it yet
    fn current_channel_state(&self) -> ChannelState {
        *self.channel_state_receiver.borrow()
    }

    /// False when the channel ended: no relay service, a refused token, or an
    /// ended login
    fn can_upload(&self) -> bool {
        self.current_channel_state().status != ChannelStatus::Ended
    }

    /// Connects to SAM and starts the gRPC connector, also without an
    /// installation folder. The reads of the log files need the folder.
    async fn start(&mut self) {
        if self.is_running {
            return;
        }

        self.is_running = true;
        self.has_completed_read = false;
        self.is_relay_welcomed = false;

        // Each start waits for a new `welcome`, and reads live from now on
        let now = Utc::now();
        {
            let mut layer = lock(&self.layer);
            layer.set_relay_state(RelayUploadState::Unknown, now);
            layer.start_reading(now);
        }
        let (grpc_state_sender, grpc_state) = watch::channel(GrpcConnectorState::default());
        let finder = GameFinder {
            installation_folder: self.folder_state.path().cloned(),
            default_address: self.default_grpc_address,
            header_rule: self.rules.header_rule.clone(),
        };
        self.grpc_connector = Some(GrpcConnector::spawn(
            finder,
            self.timings.grpc.clone(),
            grpc_state_sender,
        ));
        self.grpc_state = Some(grpc_state);
        self.check_user_configurations().await;
        self.update_announcement().await;
        // Also after a refused token or a missing relay service: a new start
        // tries again
        let _ = self.channel.connect().await;
        self.request_read();
    }

    /// At a different installation folder or at the quit. The entries that
    /// wait in the outbox or in the channel are lost: nothing of the live
    /// upload is on the disk. The events of the dropped entries of the
    /// channel settle the ledger.
    async fn stop(&mut self) {
        if !self.is_running {
            return;
        }

        self.is_running = false;
        self.has_completed_read = false;
        self.read_at = None;
        self.is_read_requested = false;
        if let Some(read) = &self.read {
            read.stop.store(true, Ordering::Relaxed);
        }
        lock(&self.layer).stop_reading();
        self.outbox.clear();
        self.grpc_connector = None;
        self.grpc_state = None;
        self.grpc_connection = GrpcConnection::Stopped;
        self.grpc_game = None;
        self.grpc_next_attempt_at = None;

        if self.channel.disconnect().await.is_ok() {
            // Each later state of the channel is from after the disconnect.
            // Thus the next start does not take a `welcome` of this run.
            let _ = self
                .channel_state_receiver
                .wait_for(|state| state.status == ChannelStatus::Idle)
                .await;
            self.channel_state = *self.channel_state_receiver.borrow_and_update();
        }
        self.expire_older_entries_request();
        // An upload of older entries ends here when the channel had none of
        // its entries, else at the events of the dropped entries
        self.complete_older_entries_upload();
    }

    async fn select_installation_folder(&mut self, path: PathBuf) {
        if self.folder_state.path() == Some(&path) {
            let state = check_folder_state_in_background(path).await;
            self.set_folder_state(state).await;
            self.check_user_configurations().await;
            return;
        }

        // The start with the new folder reads live from its time. The stop
        // also stops a read in flight and a request for older entries.
        self.stop().await;

        // The result of a read in flight is for the previous folder
        self.folder_generation += 1;
        self.reader = Some(LogFileReader::new(Arc::clone(&self.rules)));
        self.store.clear();
        self.oldest_session_start = None;
        self.folder_state = check_folder_state_in_background(path).await;
        self.start().await;
    }

    /// The log file connector is in the announcement only while it can read
    /// its interface
    async fn set_folder_state(&mut self, state: InstallationFolderState) {
        let is_change = can_read_interface(&self.folder_state) != can_read_interface(&state);
        self.folder_state = state;
        if is_change && self.is_running {
            self.update_announcement().await;
        }
    }

    async fn set_log_entry_types(&mut self, entry_types: &[String], is_on: bool) {
        let now = Utc::now();
        let entry_types: Vec<&str> = entry_types.iter().map(String::as_str).collect();
        self.update_layer(|layer| layer.set_log_entry_types(&entry_types, is_on, now));
        // The change replaced the file that was not valid
        if self.problem == Some(RuntimeProblem::LocalAccessNotLoaded) {
            self.problem = None;
        }

        self.update_announcement().await;
        self.flush_outbox().await;
    }

    async fn set_state_capability(&mut self, capability_id: StateCapabilityId, is_on: bool) {
        self.update_layer(|layer| layer.set_state_capability(capability_id, is_on));
        // The change replaced the file that was not valid
        if self.problem == Some(RuntimeProblem::LocalAccessNotLoaded) {
            self.problem = None;
        }
        self.update_announcement().await;
    }

    /// The gRPC connector is in the announcement only while it is connected
    /// to the game. The channel gets the newest values of the capabilities
    /// that are on.
    async fn handle_grpc_state(&mut self) {
        let Some(state) = self
            .grpc_state
            .as_mut()
            .map(|state| state.borrow_and_update().clone())
        else {
            return;
        };

        let is_connected = state.connection == GrpcConnection::Connected;
        let is_connection_change =
            is_connected != (self.grpc_connection == GrpcConnection::Connected);
        self.grpc_connection = state.connection;
        self.grpc_game = state.game;
        self.grpc_next_attempt_at = state.next_attempt_at;
        if is_connection_change {
            self.update_announcement().await;
        }
        if let Some(observation) = state.observation {
            self.observe_states(&observation).await;
        }
    }

    /// The connector task ended. The runtime handled its last state before.
    async fn handle_grpc_end(&mut self) {
        self.grpc_state = None;
        // The only regular end
        if self.grpc_connection == GrpcConnection::MessageNotValid {
            return;
        }

        tracing::error!("the gRPC connector stopped without a reason");
        let was_connected = self.grpc_connection == GrpcConnection::Connected;
        self.grpc_connection = GrpcConnection::Failed;
        self.grpc_game = None;
        self.grpc_next_attempt_at = None;
        if was_connected {
            self.update_announcement().await;
        }
    }

    /// Checks `USER.cfg` of each environment folder of the installation
    /// folder
    async fn check_user_configurations(&mut self) {
        let Some(folder) = self.folder_state.path().cloned() else {
            self.user_configurations.clear();
            return;
        };
        self.user_configurations =
            tokio::task::spawn_blocking(move || check_environment_folders(&folder))
                .await
                .unwrap_or_default();
    }

    /// Only for an environment folder of the last check, thus never for a
    /// different path. The log gets no path: it contains the name of the
    /// user.
    async fn set_grpc_server(
        &mut self,
        request_id: UserConfigurationRequestId,
        folder: PathBuf,
        is_on: bool,
    ) {
        let is_checked = self
            .user_configurations
            .iter()
            .any(|environment| environment.folder == folder);
        let write = if is_checked {
            let result =
                tokio::task::spawn_blocking(move || set_grpc_server(&folder, is_on, Local::now()))
                    .await;
            match result {
                Ok(Ok(change)) => {
                    if change == UserConfigurationChange::Written {
                        tracing::info!(is_on, "the gRPC server in USER.cfg changed");
                    }
                    UserConfigurationWrite::Done
                }
                Ok(Err(error)) if error.kind() == io::ErrorKind::InvalidData => {
                    tracing::info!("the program cannot change USER.cfg safely");
                    UserConfigurationWrite::NotChangeable
                }
                Ok(Err(error)) => {
                    tracing::warn!(kind = ?error.kind(), "USER.cfg was not written");
                    UserConfigurationWrite::Failed
                }
                Err(_) => {
                    tracing::error!("the write of USER.cfg stopped with a panic");
                    UserConfigurationWrite::Failed
                }
            }
        } else {
            UserConfigurationWrite::Failed
        };
        self.user_configuration_write = Some(UserConfigurationWriteResult { request_id, write });
        self.check_user_configurations().await;
    }

    /// Each value gets the environment and the build of the game of the
    /// connection
    async fn observe_states(&self, observation: &GrpcObservation) {
        let game = self.grpc_game.as_ref();
        let values: Vec<ObservedStateValue> = {
            let layer = lock(&self.layer);
            observation
                .values
                .iter()
                .filter(|value| layer.permits_state_upload(value.capability_id()))
                .map(|value| ObservedStateValue {
                    value: value.clone(),
                    capability_version: self
                        .definitions
                        .capability(value.capability_id().capability_id())
                        .version,
                    observed_at: observation.observed_at.clone(),
                    game_environment: game.and_then(|game| game.game_environment.clone()),
                    game_build: game.and_then(|game| game.game_build.clone()),
                })
                .collect()
        };
        if values.is_empty() {
            return;
        }

        let content = StateValuesContent {
            connector_id: ConnectorId::Grpc,
            connector_version: self.definitions.connector(ConnectorId::Grpc).version,
            values,
        };
        // The channel task stops only when the runtime drops its handle
        let _ = self.channel.observe_states(content).await;
    }

    /// One read at a time. A read that is requested during a read runs after
    /// it.
    fn request_read(&mut self) {
        if self.read.is_some() {
            self.is_read_requested = true;
        } else {
            self.start_read();
        }
    }

    /// The live window and the window of a request for older entries
    fn start_read(&mut self) {
        self.read_at = None;
        if !self.is_running || self.read.is_some() {
            return;
        }
        let Some(folder) = self.folder_state.path().cloned() else {
            return;
        };
        let Some(mut reader) = self.reader.take() else {
            return;
        };
        self.is_read_requested = false;

        // The entries that can go up automatically are not older than the
        // time since which the runtime reads live. The reader still reads the
        // rest of a `Game.log` that the game moved into `logbackups/`.
        let live_window = EntryWindow {
            start: Some(
                lock(&self.layer)
                    .reads_live_since()
                    .unwrap_or_else(Utc::now),
            ),
            end: None,
        };
        let mut windows = vec![live_window];
        let older_request_id = match &self.older {
            OlderEntriesStage::Reading { id, window } => {
                windows.push(*window);
                Some(*id)
            }
            _ => None,
        };

        let stop = Arc::new(AtomicBool::new(false));
        let read_stop = Arc::clone(&stop);
        let folder_generation = self.folder_generation;
        let handle = tokio::task::spawn_blocking(move || {
            let result = read_installation_folder(&folder, &mut reader, &windows, &read_stop);
            FolderRead {
                folder_generation,
                older_request_id,
                reader,
                result,
            }
        });
        self.read = Some(ReadJob { handle, stop });
    }

    async fn handle_read(&mut self, read: Result<FolderRead, JoinError>) {
        self.read = None;
        match read {
            Ok(read) if read.folder_generation == self.folder_generation => {
                self.reader = Some(read.reader);
                self.apply_read(read.older_request_id, read.result).await;
            }
            // The reader of the previous folder goes away with the read
            Ok(_) => {}
            // A panic of the reader. A new reader reads all files again, and
            // the store adds only the entries that it does not have.
            Err(_) => {
                tracing::error!("the read of the installation folder stopped with a panic");
                self.reader
                    .get_or_insert_with(|| LogFileReader::new(Arc::clone(&self.rules)));
                if let Some(path) = self.folder_state.path().cloned() {
                    self.set_folder_state(InstallationFolderState::NotReadable { path })
                        .await;
                }
                if let OlderEntriesStage::Reading { id, .. } = self.older {
                    self.older = OlderEntriesStage::Failed {
                        id,
                        error: OlderEntriesError::ReadFailed,
                    };
                }
            }
        }

        if self.is_running {
            let delay = if self.is_read_requested {
                Duration::ZERO
            } else {
                self.timings.read_interval
            };
            self.read_at = Some(Instant::now() + delay);
        }
    }

    async fn apply_read(
        &mut self,
        older_request_id: Option<OlderEntriesRequestId>,
        result: io::Result<FolderReadOutput>,
    ) {
        let Some(path) = self.folder_state.path().cloned() else {
            return;
        };
        let output = match result {
            Ok(output) => output,
            Err(error) => {
                if !matches!(
                    self.folder_state,
                    InstallationFolderState::NotReadable { .. }
                ) {
                    tracing::warn!(kind = ?error.kind(), "the installation folder cannot be read");
                }
                self.set_folder_state(InstallationFolderState::NotReadable { path })
                    .await;
                if let Some(id) = older_request_id {
                    self.fail_older_count(id, OlderEntriesError::ReadFailed);
                }
                return;
            }
        };

        self.set_folder_state(InstallationFolderState::Readable {
            path,
            environment_folders: output.environment_folders,
            log_file_count: output.log_file_count,
        })
        .await;
        let added = self.store.append(output.matches);
        self.oldest_session_start = output.oldest_session_start;

        // A read of a stopped run also adds its entries to the store: the
        // reader does not give them again, and a request for older entries
        // offers them
        if self.is_running {
            if !output.is_stopped {
                self.has_completed_read = true;
            }
            self.handle_read_entries(added).await;
        }

        if let Some(id) = older_request_id {
            self.continue_older_count(id, output.is_stopped, output.failed_file_count);
        }
    }

    /// The new entries that go up automatically wait in the outbox until the
    /// channel has the `welcome` and space
    async fn handle_read_entries(&mut self, added: Vec<Arc<RawMatch>>) {
        if !self.can_upload() {
            return;
        }
        let mut automatic_uploads = added;
        automatic_uploads.retain(|entry| lock(&self.layer).goes_up_automatically(entry));
        self.enqueue(automatic_uploads, UploadKind::Automatic).await;
    }

    async fn enqueue(&mut self, entries: Vec<Arc<RawMatch>>, kind: UploadKind) {
        if entries.is_empty() {
            return;
        }
        self.outbox.add(entries, kind);
        self.flush_outbox().await;
    }

    /// Gives the channel the next entries of the outbox, until it holds
    /// `channel_entry_limit` entries. Each event of the channel calls it
    /// again.
    async fn flush_outbox(&mut self) {
        if self.is_relay_welcomed {
            while !self.outbox.is_empty() {
                let space = self
                    .channel_entry_limit
                    .saturating_sub(self.ledger.entry_count());
                if space == 0 {
                    break;
                }

                let sendable = self.outbox.take_sendable(space, &lock(&self.layer));
                if sendable.is_empty() {
                    continue;
                }
                let mut entries = Vec::with_capacity(sendable.len());
                for (kind, entry) in sendable {
                    self.ledger.record(kind);
                    entries.push(entry);
                }
                let content = FeedEntriesContent {
                    source: self.source.clone(),
                    entries,
                };
                if self.channel.send_feed_entries(content).await.is_err() {
                    break;
                }
            }
        }

        self.complete_older_entries_upload();
    }

    async fn handle_channel_state(&mut self, state: ChannelState) {
        if self.is_running {
            if state.status == ChannelStatus::Connected {
                self.is_relay_welcomed = true;
            }
            if let Some(relay_state) = relay_upload_state(&state) {
                lock(&self.layer).set_relay_state(relay_state, Utc::now());
            }
        }

        // No entry goes up: the runtime does not keep them for the upload
        if state.status == ChannelStatus::Ended {
            self.outbox.clear();
        }

        self.channel_state = state;
        self.flush_outbox().await;
    }

    async fn handle_channel_event(&mut self, event: ChannelEvent) {
        match event {
            ChannelEvent::EntriesAccepted { entry_count } => {
                let settled = self.ledger.settle(entry_count);
                if let OlderEntriesStage::Uploading {
                    id, uploaded_count, ..
                } = &mut self.older
                {
                    let kind = UploadKind::Confirmed(*id);
                    *uploaded_count += settled
                        .iter()
                        .filter(|(settled_kind, _)| *settled_kind == kind)
                        .map(|(_, count)| count)
                        .sum::<usize>();
                }
            }
            ChannelEvent::EntriesDropped { entry_count } => {
                self.ledger.settle(entry_count);
            }
            ChannelEvent::ProgramTurnedOff => {
                self.handle_program_turned_off().await;
                return;
            }
        }

        self.flush_outbox().await;
    }

    /// The switch stops the automatic upload also when the runtime did not
    /// see the state with `program_turned_off`. Then the relay state follows
    /// the current state of the channel again, because the channel can
    /// already be connected again: then the runtime reads live from now on.
    async fn handle_program_turned_off(&mut self) {
        if !self.is_running {
            return;
        }

        lock(&self.layer).set_relay_state(RelayUploadState::Stopped, Utc::now());

        let state = self.current_channel_state();
        self.handle_channel_state(state).await;
    }

    /// Reads the log files of the window and prepares the request: the
    /// entries whose types are on, which do not go up automatically, and
    /// which the relay service does not have (`prepareOlderEntriesRequest`
    /// of the browser runtime)
    fn prepare_older_entries(&mut self, window: EntryWindow) {
        self.last_older_request_number += 1;
        let id = OlderEntriesRequestId(self.last_older_request_number);
        if !self.is_running || self.folder_state.path().is_none() {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::NotRunning,
            };
            return;
        }
        if !self.can_upload() {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::RelayNotAvailable,
            };
            return;
        }

        self.older = OlderEntriesStage::Reading { id, window };
        // The count needs a complete read with its window. A read in flight
        // stops between two files, and the next read continues it with the
        // window.
        match &self.read {
            Some(read) => {
                read.stop.store(true, Ordering::Relaxed);
                self.is_read_requested = true;
            }
            None => self.start_read(),
        }
    }

    fn fail_older_count(
        &mut self,
        read_request_id: OlderEntriesRequestId,
        error: OlderEntriesError,
    ) {
        if let OlderEntriesStage::Reading { id, .. } = self.older
            && id == read_request_id
        {
            self.older = OlderEntriesStage::Failed { id, error };
        }
    }

    /// After a read that included the window of the request
    fn continue_older_count(
        &mut self,
        read_request_id: OlderEntriesRequestId,
        is_stopped: bool,
        failed_file_count: usize,
    ) {
        let OlderEntriesStage::Reading { id, window } = self.older else {
            return;
        };
        if id != read_request_id {
            return;
        }
        if is_stopped {
            self.is_read_requested = true;
            return;
        }
        // The count takes the entries of the readable files. The paths of the
        // other files contain the name of the user, thus only their number
        // goes into the log.
        if failed_file_count > 0 {
            tracing::warn!(
                failed_file_count,
                "the count of the older entries skips the log files that cannot be read"
            );
        }

        let is_above_memory_limit = self
            .store
            .pruned_until()
            .is_some_and(|pruned_until| window.start.is_none_or(|start| start <= pruned_until));
        if is_above_memory_limit {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::TooManyEntries,
            };
            return;
        }

        let entries: Vec<Arc<RawMatch>> = {
            let layer = lock(&self.layer);
            self.store
                .values()
                .filter(|entry| layer.is_older_entry(entry, &window))
                .cloned()
                .collect()
        };
        self.older = match create_key_query(&entries) {
            Some(query) => OlderEntriesStage::CheckingRelay {
                id,
                window,
                relay_check: KeyCheck::spawn(&self.channel, query),
                entries,
            },
            None => OlderEntriesStage::WaitingForConfirmation {
                id,
                window,
                counts_by_type: count_by_rule_type(&self.rules, &entries),
                entries,
            },
        };
    }

    fn handle_older_entries_keys(&mut self, keys: Result<RelayKeys, JoinError>) {
        let OlderEntriesStage::CheckingRelay {
            id,
            window,
            entries,
            ..
        } = std::mem::take(&mut self.older)
        else {
            return;
        };
        let Some(relay_keys) = keys.ok().flatten() else {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::RelayCheckFailed,
            };
            return;
        };

        let entries: Vec<Arc<RawMatch>> = entries
            .into_iter()
            .filter(|entry| !relay_keys.contains(&entry.hash))
            .collect();
        self.older = OlderEntriesStage::WaitingForConfirmation {
            id,
            window,
            counts_by_type: count_by_rule_type(&self.rules, &entries),
            entries,
        };
    }

    /// Sends the entries of the prepared request whose types are still on
    async fn confirm_older_entries(&mut self, request_id: OlderEntriesRequestId) {
        if !matches!(self.older, OlderEntriesStage::WaitingForConfirmation { id, .. } if id == request_id)
        {
            return;
        }
        let OlderEntriesStage::WaitingForConfirmation { id, entries, .. } =
            std::mem::take(&mut self.older)
        else {
            return;
        };
        if !self.can_upload() {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::RelayNotAvailable,
            };
            return;
        }

        let mut entries = entries;
        entries.retain(|entry| lock(&self.layer).permits_upload(&entry.entry_type));
        self.older = OlderEntriesStage::Uploading {
            id,
            entry_count: entries.len(),
            uploaded_count: 0,
        };
        self.enqueue(entries, UploadKind::Confirmed(id)).await;
        self.complete_older_entries_upload();
    }

    fn cancel_older_entries(&mut self) {
        match self.older {
            OlderEntriesStage::Uploading { id, .. } => {
                self.outbox.remove(UploadKind::Confirmed(id));
                self.complete_older_entries_upload();
            }
            _ => self.older = OlderEntriesStage::Idle,
        }
    }

    /// The upload is done when no entry of the request waits in the outbox or
    /// in the channel
    fn complete_older_entries_upload(&mut self) {
        let OlderEntriesStage::Uploading {
            id,
            entry_count,
            uploaded_count,
        } = self.older
        else {
            return;
        };
        let kind = UploadKind::Confirmed(id);
        if self.outbox.count_of(kind) == 0 && self.ledger.count_of(kind) == 0 {
            self.older = OlderEntriesStage::Done {
                id,
                entry_count,
                uploaded_count,
            };
        }
    }

    /// A stop or a different folder ends the request before its confirmation
    fn expire_older_entries_request(&mut self) {
        if let Some(id) = self.older.pending_id() {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::Expired,
            };
        }
    }
}
