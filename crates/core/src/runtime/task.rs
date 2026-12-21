//! The task of the runtime: the port of `BrowserRuntime` of SAM
//! (`browserRuntime.ts`), as one loop that handles the commands, the channel,
//! the reads and the timers one after the other

use std::collections::{BTreeMap, HashSet};
use std::future::pending;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

use super::action_log::{ActionLog, ActionLogRecord, to_iso_date};
use super::actions::Actions;
use super::commands::{OlderEntriesRequestId, RuntimeCommand};
use super::entry_store::OwnEntryStore;
use super::folder_read::{FolderReadOutput, read_installation_folder};
use super::labels::load_log_entry_type_categories;
use super::outbox::{ChannelLedger, Outbox, UploadKind};
use super::snapshot::{
    GrpcConnectorSnapshot, InstallationFolderState, LogEntryTypeCategory, OlderEntriesError,
    OlderEntriesState, RuntimeProblem, RuntimeSnapshot, RuntimeStatus,
};
use super::{RuntimeConfiguration, RuntimeSpawnError, RuntimeTimings, lock};
use crate::channel::{
    ChannelClient, ChannelConfiguration, ChannelEvent, ChannelEvents, ChannelState, ChannelStatus,
    ConnectionTokenSource, FeedEntryKeysQuery, ObservedGrpcFrame, PermittedUploads,
    ReceivedActionRequest,
};
use crate::grpc::{
    GameFinder, GameTelemetryPassphrase, GrpcConnection, GrpcConnector, GrpcConnectorOutput,
    GrpcConnectorState, TriggerOutcome, trigger_game_action,
};
use crate::local_access::{LocalAccessLayer, RelayUploadState};
use crate::log_file::{EntryWindow, LogFileReader, LogFileRules, RawMatch, list_log_files};
use crate::protocol::{
    ActionResult, ActionResultContent, ActionResultReason, ActionRule, AnnounceContent,
    AnnouncedCapability, AnnouncedConnector, CapabilityId, CapabilityRule, ConnectorId,
    ConnectorRule, FeedEntriesContent, FeedEntriesSource, IsoDateTime, LocalAccessLayerSummary,
    LogEntry, SharedDefinitions,
};

/// The runtime gives the channel this number of batches at one time (see
/// `Outbox`)
const BATCHES_IN_CHANNEL: usize = 2;

/// The frames of the gRPC connector that wait for the runtime. The game
/// sends approximately 16 to 19 frames each second.
const GRPC_FRAME_CAPACITY: usize = 64;

/// The keys of the relay service. None when the check failed.
type RelayKeys = Option<HashSet<String>>;

/// A check of the keys of the relay service through the channel. A drop
/// stops the request.
struct KeyCheck(JoinHandle<RelayKeys>);

impl KeyCheck {
    fn spawn(channel: &ChannelClient, query: FeedEntryKeysQuery) -> Self {
        let channel = channel.clone();
        Self(tokio::spawn(async move {
            match channel.request_feed_entry_keys(query).await {
                Ok(keys) => Some(keys.iter().map(|key| key.as_str().to_owned()).collect()),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "the relay service did not give the keys of the older entries"
                    );
                    None
                }
            }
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

/// A drop stops the read between two files
struct ReadJob {
    handle: JoinHandle<FolderRead>,
    /// Stops the read between two files
    stop: Arc<AtomicBool>,
}

impl Drop for ReadJob {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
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
enum OlderEntriesStage {
    /// `Idle`, `Uploading`, `Done` or `Failed`: the snapshot shows all their
    /// values
    Shown(OlderEntriesState),
    /// Waits for a complete read that includes the window
    Reading {
        id: OlderEntriesRequestId,
        window: EntryWindow,
    },
    CheckingRelay {
        id: OlderEntriesRequestId,
        window: EntryWindow,
        entries: Vec<Arc<RawMatch>>,
        uncounted_types: HashSet<String>,
        relay_check: KeyCheck,
    },
    WaitingForConfirmation {
        id: OlderEntriesRequestId,
        window: EntryWindow,
        entries: Vec<Arc<RawMatch>>,
        /// The counted entries by the oldest version of their type, also of
        /// the types that are off now
        counts_by_type: BTreeMap<String, usize>,
        /// The oldest versions of the types that were off at the count
        uncounted_types: HashSet<String>,
    },
}

impl Default for OlderEntriesStage {
    fn default() -> Self {
        Self::Shown(OlderEntriesState::Idle)
    }
}

impl OlderEntriesStage {
    fn failed(request_id: OlderEntriesRequestId, error: OlderEntriesError) -> Self {
        Self::Shown(OlderEntriesState::Failed { request_id, error })
    }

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
            Self::Shown(_) => None,
        }
    }

    fn to_state(&self, layer: &LocalAccessLayer) -> OlderEntriesState {
        match self {
            Self::Shown(state) => state.clone(),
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
                uncounted_types,
                ..
            } => OlderEntriesState::WaitingForConfirmation {
                request_id: *id,
                window: *window,
                entry_count: counts_by_type
                    .iter()
                    .filter(|(rule_type, _)| layer.is_log_entry_type_on(rule_type))
                    .map(|(_, count)| count)
                    .sum(),
                has_new_types: uncounted_types
                    .iter()
                    .any(|rule_type| layer.is_log_entry_type_on(rule_type)),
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

    fn permits_grpc_upload(&self) -> bool {
        lock(&self.0).permits_grpc_upload()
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
        .unwrap_or_else(|_| {
            tracing::error!("the check of the installation folder stopped with a panic");
            InstallationFolderState::NotReadable { path }
        })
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

/// The connectors that can read their interface now, and the switches of the
/// local access layer. The gRPC connector can read its interface while it is
/// connected to the game. It announces no capabilities: the relay service
/// takes them from the catalog, because SAM decodes the frames. Thus its
/// switch is a rule of the connector, not of its capabilities. The catalog
/// also gives the action capability of the connector (`game_actions`), and
/// the action rule tells whether the runtime applies its requests.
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
            capabilities: Vec::new(),
        });
    }

    AnnounceContent {
        connectors,
        local_access_layer: LocalAccessLayerSummary {
            capability_rules: vec![CapabilityRule {
                capability_id: source.capability_id,
                is_on: summary.is_on,
                is_filtered: summary.is_filtered,
            }],
            connector_rules: vec![ConnectorRule {
                connector_id: ConnectorId::Grpc,
                is_on: layer.is_grpc_upload_on(),
            }],
            action_rules: vec![ActionRule {
                capability_id: CapabilityId::GameActions,
                is_on: layer.are_game_actions_on(),
            }],
        },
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

/// None when the connector task ended
async fn wait_for_grpc_frame(
    frames: &mut Option<mpsc::Receiver<ObservedGrpcFrame>>,
) -> Option<ObservedGrpcFrame> {
    match frames {
        Some(frames) => frames.recv().await,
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
    /// None when the connector task ended
    GrpcFrame(Option<ObservedGrpcFrame>),
    /// The trigger call of an action request ended
    ActionCall(Result<TriggerOutcome, JoinError>),
}

/// What the loop does after an event
enum NextStep {
    PublishSnapshot,
    /// The event changed no value of the snapshot. Thus the loop does not
    /// make a snapshot to compare it.
    SkipSnapshot,
    Quit,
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
        .unwrap_or_else(|| RuntimeTimings::new(&definitions));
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
        &runtime,
        ChannelConfiguration {
            definitions: Arc::clone(&definitions),
            runtime_id: configuration.runtime_id,
            runtime_version: configuration.runtime_version,
            announcement,
            timings: timings.channel.clone(),
            permitted_uploads: Arc::new(LayerPermittedUploads(Arc::clone(&layer))),
        },
        token_source,
    );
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
        has_completed_read: false,
        problem: load_problem.map(|_| RuntimeProblem::LocalAccessNotLoaded),
        read: None,
        is_read_requested: false,
        read_at: None,
        channel_state: ChannelState::default(),
        outbox: Outbox::default(),
        ledger: ChannelLedger::default(),
        older: OlderEntriesStage::default(),
        last_older_request_number: 0,
        default_grpc_address: configuration.default_grpc_address,
        passphrase: watch::Sender::new(configuration.game_telemetry_passphrase),
        is_passphrase_refused: false,
        grpc_connector: None,
        grpc_state: None,
        grpc_frames: None,
        grpc_state_value: GrpcConnectorState::default(),
        actions: Actions::default(),
        action_log: ActionLog::new(&configuration.settings_folder),
        citizen_id: configuration.citizen_id,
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

    /// A read since the last start read all files of its windows
    has_completed_read: bool,
    problem: Option<RuntimeProblem>,
    read: Option<ReadJob>,
    /// A read starts right after the read in flight
    is_read_requested: bool,
    read_at: Option<Instant>,

    /// The last state that the runtime handled
    channel_state: ChannelState,
    /// The entries that wait for the connection, only in memory
    outbox: Outbox,
    ledger: ChannelLedger,

    older: OlderEntriesStage,
    last_older_request_number: u64,

    default_grpc_address: SocketAddr,
    /// The passphrase for each connector, also after a restart
    passphrase: watch::Sender<Option<GameTelemetryPassphrase>>,
    /// The game refused the passphrase for an action. Until the next
    /// passphrase, the actions fail at once, and the snapshot shows
    /// `PassphraseWrong`.
    is_passphrase_refused: bool,
    /// Each start starts a new connector
    grpc_connector: Option<GrpcConnector>,
    grpc_state: Option<watch::Receiver<GrpcConnectorState>>,
    grpc_frames: Option<mpsc::Receiver<ObservedGrpcFrame>>,
    /// The last state of the connector that the runtime handled
    grpc_state_value: GrpcConnectorState,

    actions: Actions,
    action_log: ActionLog,
    /// The citizen of the login, for the action log
    citizen_id: String,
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
                frame = wait_for_grpc_frame(&mut self.grpc_frames) => Event::GrpcFrame(frame),
                outcome = self.actions.wait_for_call() => Event::ActionCall(outcome),
            };

            match self.handle_event(event).await {
                NextStep::PublishSnapshot => self.publish_snapshot(&snapshot),
                NextStep::SkipSnapshot => {}
                NextStep::Quit => break,
            }
        }

        // The drop of the handle ends the channel task, and the channel task
        // closes its connection. `RuntimeHandle::quit` returns after it.
        let mut channel_state = self.channel_state_receiver.clone();
        drop(self);
        while channel_state.changed().await.is_ok() {}
    }

    async fn handle_event(&mut self, event: Event) -> NextStep {
        match event {
            Event::Command(Some(command)) => return self.handle_command(command).await,
            // All handles of the runtime are dropped
            Event::Command(None) => return NextStep::Quit,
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
            // The game sends approximately 16 to 19 frames each second. Only
            // a new state of the connector changes the snapshot.
            Event::GrpcFrame(Some(frame)) => {
                if !self.handle_grpc_frame(frame).await {
                    return NextStep::SkipSnapshot;
                }
            }
            Event::GrpcFrame(None) => self.grpc_frames = None,
            Event::ActionCall(outcome) => self.handle_action_call(outcome).await,
        }
        NextStep::PublishSnapshot
    }

    async fn handle_command(&mut self, command: RuntimeCommand) -> NextStep {
        match command {
            RuntimeCommand::SelectInstallationFolder(path) => {
                self.select_installation_folder(path).await;
            }
            RuntimeCommand::SetLogEntryTypes { entry_types, is_on } => {
                self.set_log_entry_types(&entry_types, is_on).await
            }
            RuntimeCommand::SetGrpcUpload { is_on } => self.set_grpc_upload(is_on).await,
            RuntimeCommand::SetGameTelemetryPassphrase(passphrase) => {
                self.is_passphrase_refused = false;
                // Also the same passphrase: the connector tries again at once
                self.passphrase.send_replace(passphrase);
            }
            RuntimeCommand::SetGameActions { is_on } => self.set_game_actions(is_on).await,
            RuntimeCommand::PrepareOlderEntries(window) => self.prepare_older_entries(window),
            RuntimeCommand::ConfirmOlderEntries(request_id) => {
                self.confirm_older_entries(request_id).await
            }
            RuntimeCommand::CancelOlderEntries => self.cancel_older_entries(),
            RuntimeCommand::Quit => return NextStep::Quit,
        }
        NextStep::PublishSnapshot
    }

    fn create_snapshot(&self) -> RuntimeSnapshot {
        let layer = lock(&self.layer);
        let status = match (self.folder_state.path().is_some(), self.has_completed_read) {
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

        RuntimeSnapshot {
            status,
            problem: self.problem,
            channel: self.channel_state,
            installation_folder: self.folder_state.clone(),
            log_entry_types,
            older_entries: self.older.to_state(&layer),
            oldest_session_start: self.oldest_session_start,
            grpc: GrpcConnectorSnapshot {
                connection: if self.is_passphrase_refused {
                    GrpcConnection::PassphraseWrong
                } else {
                    self.grpc_state_value.connection
                },
                is_upload_on: layer.is_grpc_upload_on(),
                are_actions_on: layer.are_game_actions_on(),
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

    /// A failed write sets the problem. A successful write ends it, and
    /// replaces a file that was not loaded.
    fn update_layer(&mut self, change: impl FnOnce(&mut LocalAccessLayer) -> io::Result<()>) {
        let result = change(&mut lock(&self.layer));
        match result {
            Ok(()) => {
                if matches!(
                    self.problem,
                    Some(
                        RuntimeProblem::LocalAccessNotSaved | RuntimeProblem::LocalAccessNotLoaded
                    )
                ) {
                    self.problem = None;
                }
            }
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
            self.grpc_state_value.connection,
        );
        // The channel task stops only when the runtime drops its handle
        let _ = self.channel.update_announcement(announcement).await;
    }

    /// The newest state of the channel, also when the runtime did not handle
    /// it yet
    fn current_channel_state(&self) -> ChannelState {
        *self.channel_state_receiver.borrow()
    }

    /// The relay service sent the `welcome` of the current connection, in
    /// the last state that the runtime handled. Until then, also during a
    /// reconnect, the new entries wait in the outbox.
    fn is_welcomed(&self) -> bool {
        self.channel_state.status == ChannelStatus::Connected
    }

    /// False when the channel ended: no relay service, a refused token, or an
    /// ended login
    fn can_upload(&self) -> bool {
        self.current_channel_state().status != ChannelStatus::Ended
    }

    /// Connects to SAM and starts the gRPC connector, also without an
    /// installation folder. The reads of the log files need the folder.
    async fn start(&mut self) {
        self.has_completed_read = false;

        // Each start waits for a new `welcome`, and reads live from now on
        let now = Utc::now();
        {
            let mut layer = lock(&self.layer);
            layer.set_relay_state(RelayUploadState::Unknown, now);
            layer.start_reading(now);
        }
        let (grpc_state_sender, grpc_state) = watch::channel(GrpcConnectorState::default());
        let (grpc_frame_sender, grpc_frames) = mpsc::channel(GRPC_FRAME_CAPACITY);
        let finder = GameFinder {
            installation_folder: self.folder_state.path().cloned(),
            default_address: self.default_grpc_address,
            header_rule: self.rules.header_rule.clone(),
        };
        // The drop of the connector of the previous folder stops it
        self.grpc_connector = Some(GrpcConnector::spawn(
            finder,
            self.timings.grpc.clone(),
            self.passphrase.subscribe(),
            GrpcConnectorOutput {
                state: grpc_state_sender,
                frames: grpc_frame_sender,
            },
        ));
        self.grpc_state = Some(grpc_state);
        self.grpc_frames = Some(grpc_frames);
        self.grpc_state_value = GrpcConnectorState::default();
        self.update_announcement().await;
        // Also after a refused token or a missing relay service: a new start
        // tries again
        let _ = self.channel.connect().await;
        self.request_read();
    }

    async fn select_installation_folder(&mut self, path: PathBuf) {
        if self.folder_state.path() == Some(&path) {
            let state = check_folder_state_in_background(path).await;
            self.set_folder_state(state).await;
        } else {
            self.restart_with_folder(path).await;
        }
    }

    /// The runtime starts again, and reads the new folder live from the
    /// start. The entries that wait in the outbox or in the channel are lost:
    /// nothing of the live upload is on the disk. The events of the dropped
    /// entries of the channel settle the ledger.
    async fn restart_with_folder(&mut self, path: PathBuf) {
        // The result of a read in flight is for the previous folder
        if let Some(read) = &self.read {
            read.stop.store(true, Ordering::Relaxed);
        }
        self.folder_generation += 1;
        self.reader = Some(LogFileReader::new(Arc::clone(&self.rules)));
        self.store.clear();
        self.oldest_session_start = None;
        self.outbox.clear();

        if self.channel.disconnect().await.is_ok() {
            // Each later state of the channel is from after the disconnect.
            // Thus the start does not take a `welcome` of the previous
            // folder.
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

        self.folder_state = check_folder_state_in_background(path).await;
        self.start().await;
    }

    /// The log file connector is in the announcement only while it can read
    /// its interface
    async fn set_folder_state(&mut self, state: InstallationFolderState) {
        let is_change = can_read_interface(&self.folder_state) != can_read_interface(&state);
        self.folder_state = state;
        if is_change {
            self.update_announcement().await;
        }
    }

    async fn set_log_entry_types(&mut self, entry_types: &[String], is_on: bool) {
        let now = Utc::now();
        let entry_types: Vec<&str> = entry_types.iter().map(String::as_str).collect();
        self.update_layer(|layer| layer.set_log_entry_types(&entry_types, is_on, now));
        self.update_announcement().await;
        self.flush_outbox().await;
    }

    async fn set_grpc_upload(&mut self, is_on: bool) {
        let now = Utc::now();
        self.update_layer(|layer| layer.set_grpc_upload(is_on, now));
        self.update_announcement().await;
    }

    /// The requests that wait get the result of the new switch when they
    /// start
    async fn set_game_actions(&mut self, is_on: bool) {
        let now = Utc::now();
        self.update_layer(|layer| layer.set_game_actions(is_on, now));
        self.update_announcement().await;
    }

    /// The gRPC connector is in the announcement only while it is connected
    /// to the game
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
            is_connected != (self.grpc_state_value.connection == GrpcConnection::Connected);
        self.grpc_state_value = state;
        if is_connection_change {
            self.update_announcement().await;
        }
    }

    /// The connector publishes the state of a connection before its first
    /// frame. Thus the announcement with the connector goes to the channel
    /// before the frame, also when the loop takes the frame first. The
    /// channel asks the local access layer. True when it handled a new state
    /// of the connector.
    async fn handle_grpc_frame(&mut self, frame: ObservedGrpcFrame) -> bool {
        let has_new_state = self
            .grpc_state
            .as_ref()
            .is_some_and(|state| state.has_changed().unwrap_or(false));
        if has_new_state {
            self.handle_grpc_state().await;
        }
        // The channel task stops only when the runtime drops its handle
        let _ = self.channel.observe_grpc_frame(frame).await;
        has_new_state
    }

    /// The connector task ended. The runtime handled its last state before.
    async fn handle_grpc_end(&mut self) {
        self.grpc_state = None;
        // The only regular end
        if self.grpc_state_value.connection == GrpcConnection::MessageNotValid {
            return;
        }

        tracing::error!("the gRPC connector stopped without a reason");
        let was_connected = self.grpc_state_value.connection == GrpcConnection::Connected;
        self.grpc_state_value = GrpcConnectorState {
            connection: GrpcConnection::Failed,
            ..GrpcConnectorState::default()
        };
        if was_connected {
            self.update_announcement().await;
        }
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
        if self.read.is_some() {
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
                    self.older = OlderEntriesStage::failed(id, OlderEntriesError::ReadFailed);
                }
            }
        }

        let delay = if self.is_read_requested {
            Duration::ZERO
        } else {
            self.timings.read_interval
        };
        self.read_at = Some(Instant::now() + delay);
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

        if !output.is_stopped {
            self.has_completed_read = true;
        }
        self.handle_read_entries(added).await;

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
        if self.is_welcomed() {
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
        if let Some(relay_state) = relay_upload_state(&state) {
            lock(&self.layer).set_relay_state(relay_state, Utc::now());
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
                if let OlderEntriesStage::Shown(OlderEntriesState::Uploading {
                    request_id,
                    uploaded_count,
                    ..
                }) = &mut self.older
                {
                    let kind = UploadKind::Confirmed(*request_id);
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
            ChannelEvent::ActionRequested(request) => {
                self.handle_action_request(request).await;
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
        if self.folder_state.path().is_none() {
            self.older = OlderEntriesStage::failed(id, OlderEntriesError::NoInstallationFolder);
            return;
        }
        if !self.can_upload() {
            self.older = OlderEntriesStage::failed(id, OlderEntriesError::RelayNotAvailable);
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
            self.older = OlderEntriesStage::failed(id, error);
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
            self.older = OlderEntriesStage::failed(id, OlderEntriesError::TooManyEntries);
            return;
        }

        let (entries, uncounted_types) = {
            let layer = lock(&self.layer);
            let entries: Vec<Arc<RawMatch>> = self
                .store
                .values()
                .filter(|entry| layer.is_older_entry(entry, &window))
                .cloned()
                .collect();
            let uncounted_types = self
                .rules
                .entry_types()
                .map(|(_, rule_type)| rule_type)
                .filter(|rule_type| !layer.is_log_entry_type_on(rule_type))
                .map(str::to_owned)
                .collect();
            (entries, uncounted_types)
        };
        self.older = match create_key_query(&entries) {
            Some(query) => OlderEntriesStage::CheckingRelay {
                id,
                window,
                relay_check: KeyCheck::spawn(&self.channel, query),
                entries,
                uncounted_types,
            },
            None => OlderEntriesStage::WaitingForConfirmation {
                id,
                window,
                counts_by_type: count_by_rule_type(&self.rules, &entries),
                entries,
                uncounted_types,
            },
        };
    }

    fn handle_older_entries_keys(&mut self, keys: Result<RelayKeys, JoinError>) {
        let OlderEntriesStage::CheckingRelay {
            id,
            window,
            entries,
            uncounted_types,
            ..
        } = std::mem::take(&mut self.older)
        else {
            return;
        };
        if keys.is_err() {
            tracing::error!("the check of the keys of the older entries stopped with a panic");
        }
        let Some(relay_keys) = keys.ok().flatten() else {
            self.older = OlderEntriesStage::failed(id, OlderEntriesError::RelayCheckFailed);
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
            uncounted_types,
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
            self.older = OlderEntriesStage::failed(id, OlderEntriesError::RelayNotAvailable);
            return;
        }

        let mut entries = entries;
        entries.retain(|entry| lock(&self.layer).permits_upload(&entry.entry_type));
        self.older = OlderEntriesStage::Shown(OlderEntriesState::Uploading {
            request_id: id,
            entry_count: entries.len(),
            uploaded_count: 0,
        });
        self.enqueue(entries, UploadKind::Confirmed(id)).await;
        self.complete_older_entries_upload();
    }

    fn cancel_older_entries(&mut self) {
        match self.older {
            OlderEntriesStage::Shown(OlderEntriesState::Uploading { request_id, .. }) => {
                self.outbox.remove(UploadKind::Confirmed(request_id));
                self.complete_older_entries_upload();
            }
            _ => self.older = OlderEntriesStage::default(),
        }
    }

    /// The upload is done when no entry of the request waits in the outbox or
    /// in the channel
    fn complete_older_entries_upload(&mut self) {
        let OlderEntriesStage::Shown(OlderEntriesState::Uploading {
            request_id,
            entry_count,
            uploaded_count,
        }) = self.older
        else {
            return;
        };
        let kind = UploadKind::Confirmed(request_id);
        if self.outbox.count_of(kind) == 0 && self.ledger.count_of(kind) == 0 {
            self.older = OlderEntriesStage::Shown(OlderEntriesState::Done {
                request_id,
                entry_count,
                uploaded_count,
            });
        }
    }

    /// A different installation folder ends the request before its
    /// confirmation
    fn expire_older_entries_request(&mut self) {
        if let Some(id) = self.older.pending_id() {
            self.older = OlderEntriesStage::failed(id, OlderEntriesError::Expired);
        }
    }

    /// The checks of an action request before its call, in this order: the
    /// time to live, the switch, the passphrase and the connection to the
    /// game. None: the call can start. Only the game checks the name of the
    /// action: the list of the actions belongs to SAM.
    fn check_action(
        &self,
        request: &ReceivedActionRequest,
        now: Instant,
    ) -> Option<(ActionResult, &'static str)> {
        let content = &request.content;
        let time_to_live = Duration::from_millis(u64::from(content.time_to_live_milliseconds));
        if now.saturating_duration_since(request.received_at) >= time_to_live {
            return Some((ActionResult::Expired, "time_to_live_ended"));
        }
        if !lock(&self.layer).are_game_actions_on() {
            return Some((ActionResult::Refused, "actions_off"));
        }
        if self.passphrase.borrow().is_none() {
            return Some((ActionResult::Failed, "passphrase_missing"));
        }
        if self.is_passphrase_refused
            || self.grpc_state_value.connection == GrpcConnection::PassphraseWrong
        {
            return Some((ActionResult::Failed, "passphrase_wrong"));
        }
        if self.grpc_state_value.connected_address.is_none() {
            return Some((ActionResult::Failed, "game_not_connected"));
        }
        None
    }

    /// Each request gets one result. A request that the relay service sends
    /// again gets the same result again.
    async fn handle_action_request(&mut self, request: ReceivedActionRequest) {
        let now = Instant::now();
        let request_id = &request.content.request_id;
        if let Some(result) = self.actions.remembered_result(request_id, now) {
            // The channel task stops only when the runtime drops its handle
            let _ = self.channel.send_action_result(result).await;
            return;
        }
        if self.actions.has_request(request_id) {
            return;
        }

        if let Some((result, reason)) = self.check_action(&request, now) {
            self.complete_action(&request, result, ActionResultReason::parse(reason).ok())
                .await;
            return;
        }
        if !self.actions.enqueue(request.clone()) {
            tracing::warn!("too many action requests wait: the runtime refuses the request");
            self.complete_action(
                &request,
                ActionResult::Refused,
                ActionResultReason::parse("too_many_requests").ok(),
            )
            .await;
            return;
        }
        self.start_next_action().await;
    }

    /// Starts the call of the next request. The checks apply again, because
    /// the switch, the passphrase or the connection can change while the
    /// request waits.
    async fn start_next_action(&mut self) {
        while let Some(request) = self.actions.next_request() {
            let checked = self.check_action(&request, Instant::now());
            let passphrase = self.passphrase.borrow().clone();
            let (None, Some(passphrase), Some(address)) =
                (checked, passphrase, self.grpc_state_value.connected_address)
            else {
                let (result, reason) =
                    checked.unwrap_or((ActionResult::Failed, "game_not_connected"));
                self.complete_action(&request, result, ActionResultReason::parse(reason).ok())
                    .await;
                continue;
            };

            let timings = &self.timings.grpc;
            let connect_timeout = timings.connect_timeout;
            // The game can answer after the hold time
            let answer_timeout = timings.action_answer_timeout
                + Duration::from_millis(u64::from(
                    request.content.hold_milliseconds.unwrap_or_default(),
                ));
            let action_name = request.content.action_name.clone();
            let hold_milliseconds = request.content.hold_milliseconds;
            let handle = tokio::spawn(async move {
                trigger_game_action(
                    address,
                    &passphrase,
                    &action_name,
                    hold_milliseconds,
                    connect_timeout,
                    answer_timeout,
                )
                .await
            });
            self.actions.start(request, handle);
        }
    }

    async fn handle_action_call(&mut self, outcome: Result<TriggerOutcome, JoinError>) {
        let Some(call) = self.actions.take_running() else {
            return;
        };
        let outcome = outcome.unwrap_or_else(|_| {
            tracing::error!("the trigger of a game action stopped with a panic");
            TriggerOutcome::NotAnswered
        });
        if outcome == TriggerOutcome::Unauthenticated {
            tracing::info!("the game refused the passphrase of Game Telemetry for an action");
            self.is_passphrase_refused = true;
        }
        let (result, reason) = outcome.to_result();
        self.complete_action(&call.request, result, reason).await;
        drop(call);
        self.start_next_action().await;
    }

    /// Writes the request with its result into the action log, and sends the
    /// result to SAM
    async fn complete_action(
        &mut self,
        request: &ReceivedActionRequest,
        result: ActionResult,
        reason: Option<ActionResultReason>,
    ) {
        let content = ActionResultContent {
            request_id: request.content.request_id.clone(),
            result,
            reason,
        };
        self.actions.remember(content.clone(), Instant::now());

        let now = Utc::now();
        let received_at = TimeDelta::from_std(request.received_at.elapsed())
            .ok()
            .and_then(|age| now.checked_sub_signed(age))
            .unwrap_or(now);
        let record = ActionLogRecord {
            received_at: to_iso_date(received_at),
            completed_at: to_iso_date(now),
            citizen_id: self.citizen_id.clone(),
            request_id: content.request_id.clone(),
            action_name: request.content.action_name.clone(),
            hold_milliseconds: request.content.hold_milliseconds,
            result: content.result,
            reason: content.reason.clone(),
        };
        let action_log = self.action_log.clone();
        let written = tokio::task::spawn_blocking(move || action_log.append(&record)).await;
        match written {
            Ok(Ok(())) => {
                if self.problem == Some(RuntimeProblem::ActionLogNotWritten) {
                    self.problem = None;
                }
            }
            Ok(Err(error)) => {
                tracing::warn!(kind = ?error.kind(), "the action log was not written");
                self.problem = Some(RuntimeProblem::ActionLogNotWritten);
            }
            Err(_) => {
                tracing::error!("the write of the action log stopped with a panic");
                self.problem = Some(RuntimeProblem::ActionLogNotWritten);
            }
        }

        // The debug format escapes a line break: the protocol limits only the
        // length of the name
        tracing::info!(
            action_name = ?request.content.action_name,
            %result,
            "the runtime completed an action request"
        );
        // The channel task stops only when the runtime drops its handle
        let _ = self.channel.send_action_result(content).await;
    }
}
