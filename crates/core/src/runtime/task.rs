//! The task of the runtime: the port of `BrowserRuntime` of SAM
//! (`browserRuntime.ts`), as one loop that handles the commands, the channel,
//! the reads and the timers one after the other

use std::collections::{BTreeMap, HashSet};
use std::future::pending;
use std::io;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use tokio::sync::{mpsc, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

use super::commands::{OlderEntriesRequestId, RuntimeCommand};
use super::entry_store::OwnEntryStore;
use super::folder_read::{FolderReadOutput, read_installation_folder};
use super::labels::load_log_entry_type_categories;
use super::outbox::{ChannelLedger, Outbox, UploadKind};
use super::snapshot::{
    InstallationFolderState, LogEntryTypeCategory, OlderEntriesError, OlderEntriesState,
    RuntimeProblem, RuntimeSnapshot, RuntimeStatus, UploadSummary,
};
use super::{RuntimeConfiguration, RuntimeSpawnError, RuntimeTimings, lock};
use crate::channel::{
    ChannelClient, ChannelCloseReason, ChannelConfiguration, ChannelEvent, ChannelEvents,
    ChannelState, ChannelStatus, ConnectionTokenSource, FeedEntryKeysQuery, PermittedEntries,
};
use crate::local_access::{
    EntryTimeRange, LocalAccessLayer, ReadingEnd, RelayUploadState, find_time_range,
};
use crate::log_file::{EntryWindow, LogFileReader, LogFileRules, RawMatch, list_log_files};
use crate::protocol::{
    AnnounceContent, AnnouncedCapability, AnnouncedConnector, CapabilityId, CapabilityRule,
    ConnectorId, FeedEntriesContent, FeedEntriesSource, IsoDateTime, LocalAccessLayerSummary,
    LogEntry, RelayCloseReason, RuntimeKind, SharedDefinitions,
};

/// `MAXIMUM_KEY_PAGES` of the browser runtime: 2 times the entries of the
/// store with the maximum keys of a page. Above it, the runtime sends the
/// entries without a check, and the relay service removes the duplicates.
const MAXIMUM_KEY_PAGES: u32 = 50;

/// The runtime gives the channel this number of batches at one time (see
/// `Outbox`)
const BATCHES_IN_CHANNEL: usize = 2;

/// The keys of the relay service. None when the check failed.
type RelayKeys = Option<HashSet<String>>;

/// A check of the keys of the relay service through the channel. A drop
/// stops the request.
struct KeyCheck(JoinHandle<RelayKeys>);

impl KeyCheck {
    fn spawn(channel: &ChannelClient, range: EntryTimeRange, timeout: Duration) -> Self {
        let channel = channel.clone();
        Self(tokio::spawn(async move {
            let query = FeedEntryKeysQuery {
                start: Some(to_iso_date_time(range.start)?),
                end: Some(to_iso_date_time(range.end)?),
                maximum_page_count: MAXIMUM_KEY_PAGES,
            };
            let keys = tokio::time::timeout(timeout, channel.request_feed_entry_keys(query))
                .await
                .ok()?
                .ok()?;
            Some(
                keys.keys
                    .into_iter()
                    .map(|key| key.as_str().to_owned())
                    .collect(),
            )
        }))
    }
}

impl Drop for KeyCheck {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn to_iso_date_time(time: DateTime<Utc>) -> Option<IsoDateTime> {
    IsoDateTime::parse(&time.to_rfc3339_opts(SecondsFormat::Millis, true)).ok()
}

/// The check for the upload after a start
struct FirstUploadCheck {
    relay_check: KeyCheck,
    checked_keys: Vec<String>,
    candidates: Vec<Arc<RawMatch>>,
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
struct LayerPermittedEntries(Arc<Mutex<LocalAccessLayer>>);

impl PermittedEntries for LayerPermittedEntries {
    fn select_permitted_entries(
        &self,
        _source: &FeedEntriesSource,
        mut entries: Vec<LogEntry>,
    ) -> Vec<LogEntry> {
        let layer = lock(&self.0);
        entries.retain(|entry| layer.permits_upload(&entry.entry_type));
        entries
    }
}

/// The state of the relay service for the local access layer. None: the
/// channel state does not tell it, for example during a reconnect.
///
/// The switch of the organization stops the uploads. An automatic upload
/// after the program is on again does not send the entries of the time in
/// which it was off (decision 27 of the concept).
fn relay_upload_state(state: &ChannelState) -> Option<RelayUploadState> {
    if state.is_program_turned_off() {
        return Some(RelayUploadState::Stopped);
    }

    match state.status {
        ChannelStatus::Connected => Some(RelayUploadState::Accepting),
        // The newer connection of the same runtime continues
        ChannelStatus::Ended => (state.close_reason
            != Some(ChannelCloseReason::Relay(RelayCloseReason::Replaced)))
        .then_some(RelayUploadState::Ended),
        ChannelStatus::Idle | ChannelStatus::Connecting | ChannelStatus::WaitingForReconnect => {
            None
        }
    }
}

fn check_folder_state(path: PathBuf) -> InstallationFolderState {
    match list_log_files(&path) {
        Ok(listing) => InstallationFolderState::Readable {
            path,
            channel_folders: listing.channel_folders,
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

/// The connector can read its interface only when its folder is readable
fn create_announcement(
    source: &FeedEntriesSource,
    layer: &LocalAccessLayer,
    folder_state: &InstallationFolderState,
) -> AnnounceContent {
    let summary = layer.announcement_summary();
    let connectors = match folder_state {
        InstallationFolderState::NotReadable { .. } => Vec::new(),
        InstallationFolderState::NotSelected | InstallationFolderState::Readable { .. } => {
            vec![AnnouncedConnector {
                id: source.connector_id,
                version: source.connector_version,
                capabilities: vec![AnnouncedCapability {
                    id: source.capability_id,
                    version: source.capability_version,
                }],
            }]
        }
    };

    AnnounceContent {
        connectors,
        local_access_layer: LocalAccessLayerSummary {
            capability_rules: vec![CapabilityRule {
                capability_id: source.capability_id,
                is_on: summary.is_on,
                is_filtered: summary.is_filtered,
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
    FirstUploadKeys(Result<RelayKeys, JoinError>),
    OlderEntriesKeys(Result<RelayKeys, JoinError>),
    ReadTimer,
    Heartbeat,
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
    let rules = Arc::new(LogFileRules::load()?);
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
    let channel_entry_limit = BATCHES_IN_CHANNEL * log_entries.maximum_entries_per_batch;
    let announcement = create_announcement(&source, &lock(&layer), &folder_state);

    let (channel, channel_events) = ChannelClient::spawn(
        ChannelConfiguration {
            definitions,
            runtime_id: configuration.runtime_id,
            runtime_kind: RuntimeKind::DesktopCompanion,
            runtime_version: configuration.runtime_version,
            announcement,
            timings: timings.channel.clone(),
            permitted_entries: Some(Arc::new(LayerPermittedEntries(Arc::clone(&layer)))),
        },
        token_source,
    )
    .map_err(|_| RuntimeSpawnError::NoRuntime)?;
    let (commands, command_receiver) = mpsc::unbounded_channel();

    let task = RuntimeTask {
        reader: Arc::new(Mutex::new(LogFileReader::new(Arc::clone(&rules)))),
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
        newest_log_line_at: None,
        oldest_session_start: None,
        is_running: false,
        has_completed_read: false,
        problem: load_problem.map(|_| RuntimeProblem::LocalAccessNotLoaded),
        read: None,
        is_read_requested: false,
        read_at: None,
        heartbeat_at: None,
        channel_state: ChannelState::default(),
        relay_state: RelayUploadState::Unknown,
        is_relay_welcomed: false,
        is_first_upload_done: false,
        first_upload_check: None,
        relay_check_at: None,
        waiting_keys: HashSet::new(),
        outbox: Outbox::default(),
        ledger: ChannelLedger::default(),
        uploads: UploadSummary::default(),
        older: OlderEntriesStage::Idle,
        last_older_request_number: 0,
    };
    let (snapshot_sender, snapshot) = watch::channel(task.create_snapshot());
    runtime.spawn(task.run(snapshot_sender));

    Ok((commands, snapshot))
}

struct RuntimeTask {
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
    /// A new reader for each folder
    reader: Arc<Mutex<LogFileReader>>,
    store: OwnEntryStore,
    newest_log_line_at: Option<DateTime<Utc>>,
    oldest_session_start: Option<DateTime<Utc>>,

    is_running: bool,
    /// A read of this run read all files of its windows
    has_completed_read: bool,
    problem: Option<RuntimeProblem>,
    read: Option<ReadJob>,
    /// A read starts right after the read in flight
    is_read_requested: bool,
    read_at: Option<Instant>,
    heartbeat_at: Option<Instant>,

    /// The last state that the runtime handled
    channel_state: ChannelState,
    /// The value that the layer got last
    relay_state: RelayUploadState,
    /// The relay service sent the `welcome` in this run
    is_relay_welcomed: bool,
    /// The check of the entries that were read before the first upload of
    /// this run is done (see `run_first_upload`)
    is_first_upload_done: bool,
    first_upload_check: Option<FirstUploadCheck>,
    /// After a failed check, the next check waits until this time
    relay_check_at: Option<Instant>,
    /// The keys of the entries that wait for the first upload of this run
    waiting_keys: HashSet<String>,
    outbox: Outbox,
    ledger: ChannelLedger,
    uploads: UploadSummary,

    older: OlderEntriesStage,
    last_older_request_number: u64,
}

impl RuntimeTask {
    async fn run(mut self, snapshot: watch::Sender<RuntimeSnapshot>) {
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
                keys = wait_for_keys(
                    self.first_upload_check.as_mut().map(|check| &mut check.relay_check),
                ) => Event::FirstUploadKeys(keys),
                keys = wait_for_keys(self.older.relay_check()) => Event::OlderEntriesKeys(keys),
                () = sleep_until(self.read_at) => Event::ReadTimer,
                () = sleep_until(self.heartbeat_at) => Event::Heartbeat,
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
                self.quit().await;
                return ControlFlow::Break(());
            }
            Event::ChannelState(true) => {
                let state = *self.channel_state_receiver.borrow_and_update();
                self.handle_channel_state(state).await;
            }
            Event::ChannelState(false) | Event::Channel(None) => self.is_channel_running = false,
            Event::Channel(Some(event)) => self.handle_channel_event(event).await,
            Event::Read(read) => self.handle_read(read).await,
            Event::FirstUploadKeys(keys) => self.handle_first_upload_keys(keys).await,
            Event::OlderEntriesKeys(keys) => self.handle_older_entries_keys(keys),
            Event::ReadTimer => self.start_read(),
            Event::Heartbeat => self.heartbeat(),
        }
        ControlFlow::Continue(())
    }

    async fn handle_command(&mut self, command: RuntimeCommand) -> ControlFlow<()> {
        match command {
            RuntimeCommand::Start => self.start().await,
            RuntimeCommand::Stop => self.stop(ReadingEnd::Stop).await,
            RuntimeCommand::SelectInstallationFolder(path) => {
                self.select_installation_folder(path).await;
            }
            RuntimeCommand::SetLogEntryTypes { entry_types, is_on } => {
                self.set_log_entry_types(&entry_types, is_on).await
            }
            RuntimeCommand::PrepareOlderEntries(window) => self.prepare_older_entries(window),
            RuntimeCommand::ConfirmOlderEntries(request_id) => {
                self.confirm_older_entries(request_id).await
            }
            RuntimeCommand::CancelOlderEntries => self.cancel_older_entries(),
            RuntimeCommand::Quit => {
                self.quit().await;
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    }

    fn create_snapshot(&self) -> RuntimeSnapshot {
        let layer = lock(&self.layer);
        let status = match (self.is_running, self.has_completed_read) {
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
            uploads: self.uploads,
            older_entries: self.older.to_state(&layer),
            newest_log_line_at: self.newest_log_line_at,
            oldest_session_start: self.oldest_session_start,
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

    async fn update_announcement(&mut self) {
        let announcement =
            create_announcement(&self.source, &lock(&self.layer), &self.folder_state);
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

    async fn start(&mut self) {
        if self.is_running {
            return;
        }
        if self.folder_state.path().is_none() {
            self.problem = Some(RuntimeProblem::NoInstallationFolder);
            return;
        }
        if self.problem == Some(RuntimeProblem::NoInstallationFolder) {
            self.problem = None;
        }

        self.is_running = true;
        self.has_completed_read = false;
        self.relay_state = RelayUploadState::Unknown;
        self.is_relay_welcomed = false;
        self.is_first_upload_done = false;
        self.first_upload_check = None;
        self.relay_check_at = None;

        let now = Utc::now();
        // Like the new layer of the browser runtime at each start: each start
        // waits for a new `welcome`
        self.update_layer(|layer| {
            layer.set_relay_state(RelayUploadState::Unknown, now)?;
            layer.start_reading(now)
        });
        self.update_announcement().await;
        // Also after a refused token or a missing relay service: a new start
        // tries again
        let _ = self.channel.connect().await;
        // The entries of the previous run can be in the live periods and wait
        // for their upload
        self.waiting_keys.extend(self.store.keys().cloned());

        self.heartbeat_at = Some(Instant::now() + self.timings.heartbeat_interval);
        self.request_read();
    }

    /// A stop (also when the runtime does not read: a next start must not
    /// continue the period of a previous run) or a quit
    async fn stop(&mut self, reading_end: ReadingEnd) {
        let now = Utc::now();
        if !self.is_running {
            if reading_end == ReadingEnd::Stop {
                self.update_layer(|layer| layer.stop_reading(ReadingEnd::Stop, now));
            }
            return;
        }

        self.is_running = false;
        self.has_completed_read = false;
        self.read_at = None;
        self.heartbeat_at = None;
        self.is_read_requested = false;
        if let Some(read) = &self.read {
            read.stop.store(true, Ordering::Relaxed);
        }
        self.first_upload_check = None;
        self.update_layer(|layer| layer.stop_reading(reading_end, now));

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
    }

    async fn quit(&mut self) {
        if self.is_running {
            self.stop(ReadingEnd::Quit).await;
        }
    }

    async fn select_installation_folder(&mut self, path: PathBuf) {
        if self.folder_state.path() == Some(&path) {
            let state = check_folder_state_in_background(path).await;
            self.set_folder_state(state).await;
            return;
        }

        let was_running = self.is_running;
        // No line of the new folder continues the period of the previous
        // folder
        self.stop(ReadingEnd::Stop).await;

        // The result of a read in flight is for the previous folder
        if let Some(read) = &self.read {
            read.stop.store(true, Ordering::Relaxed);
        }
        self.folder_generation += 1;
        self.reader = Arc::new(Mutex::new(LogFileReader::new(Arc::clone(&self.rules))));
        self.expire_older_entries_request();
        // The live periods are the times of the previous folder
        self.update_layer(LocalAccessLayer::remove_live_periods);
        self.waiting_keys.clear();
        self.store.clear();
        self.newest_log_line_at = None;
        self.oldest_session_start = None;
        self.folder_state = check_folder_state_in_background(path).await;
        if self.problem == Some(RuntimeProblem::NoInstallationFolder) {
            self.problem = None;
        }

        if was_running {
            self.start().await;
        }
    }

    /// The connector is in the announcement only while its folder is
    /// readable
    async fn set_folder_state(&mut self, state: InstallationFolderState) {
        let is_not_readable = |state: &InstallationFolderState| {
            matches!(state, InstallationFolderState::NotReadable { .. })
        };
        let is_change = is_not_readable(&self.folder_state) != is_not_readable(&state);
        self.folder_state = state;
        if is_change && self.is_running {
            self.update_announcement().await;
        }
    }

    async fn set_log_entry_types(&mut self, entry_types: &[String], is_on: bool) {
        let now = Utc::now();
        let entry_types: Vec<&str> = entry_types.iter().map(String::as_str).collect();
        let is_running = self.is_running;
        self.update_layer(|layer| {
            layer.set_log_entry_types(&entry_types, is_on, now)?;
            if is_running {
                layer.heartbeat(now)?;
            }
            Ok(())
        });
        // The change replaced the file that was not valid
        if self.problem == Some(RuntimeProblem::LocalAccessNotLoaded) {
            self.problem = None;
        }

        self.update_announcement().await;
        self.flush_outbox().await;
    }

    fn heartbeat(&mut self) {
        self.heartbeat_at = None;
        if !self.is_running {
            return;
        }

        self.heartbeat_at = Some(Instant::now() + self.timings.heartbeat_interval);
        let now = Utc::now();
        self.update_layer(|layer| layer.heartbeat(now));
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
        self.is_read_requested = false;

        // The entries that can go up automatically are not older than the
        // oldest stored live period. Its entries that did not go up yet go
        // up after the check of the relay (see `run_first_upload`).
        let now = Utc::now();
        let live_window = EntryWindow {
            start: Some(
                lock(&self.layer)
                    .oldest_live_period_start(now)
                    .unwrap_or(now),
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
        let reader = Arc::clone(&self.reader);
        let folder_generation = self.folder_generation;
        let handle = tokio::task::spawn_blocking(move || FolderRead {
            folder_generation,
            older_request_id,
            result: read_installation_folder(&folder, &reader, &windows, &read_stop),
        });
        self.read = Some(ReadJob { handle, stop });
    }

    async fn handle_read(&mut self, read: Result<FolderRead, JoinError>) {
        self.read = None;
        match read {
            Ok(read) if read.folder_generation == self.folder_generation => {
                self.apply_read(read).await;
            }
            Ok(_) => {}
            // A panic of the reader
            Err(_) => {
                tracing::error!("the read of the installation folder stopped with a panic");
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

    async fn apply_read(&mut self, read: FolderRead) {
        let Some(path) = self.folder_state.path().cloned() else {
            return;
        };
        let output = match read.result {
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
                if let Some(id) = read.older_request_id {
                    self.fail_older_count(id, OlderEntriesError::ReadFailed);
                }
                return;
            }
        };

        self.set_folder_state(InstallationFolderState::Readable {
            path,
            channel_folders: output.channel_folders,
            log_file_count: output.log_file_count,
        })
        .await;
        let appended = self.store.append(output.matches);
        for key in &appended.removed_keys {
            self.waiting_keys.remove(key);
        }
        // A read of an older window must not move the time back
        if output.newest_log_line_at > self.newest_log_line_at {
            self.newest_log_line_at = output.newest_log_line_at;
        }
        self.oldest_session_start = output.oldest_session_start;

        // A read of a stopped run also adds its entries to the store: the
        // reader does not give them again, and the next start offers them
        if self.is_running {
            if !output.is_stopped {
                self.has_completed_read = true;
            }
            self.handle_read_entries(appended.added).await;
        }

        if let Some(id) = read.older_request_id {
            self.continue_older_count(id, output.is_stopped, output.failed_file_count);
        }
    }

    async fn handle_read_entries(&mut self, added: Vec<Arc<RawMatch>>) {
        if !self.can_upload() {
            return;
        }

        if !self.is_first_upload_done {
            self.waiting_keys
                .extend(added.iter().map(|entry| entry.hash.clone()));
            self.run_first_upload().await;
            return;
        }

        let automatic_uploads = lock(&self.layer).select_automatic_uploads(added, Utc::now());
        self.enqueue(automatic_uploads, UploadKind::Automatic).await;
    }

    /// The first upload of a run: the entries that were read before it. They
    /// can be in the live periods of a previous run, thus the relay service
    /// can already have them. It needs a complete read and the `welcome`:
    /// before the `welcome`, the layer does not know the switches.
    async fn run_first_upload(&mut self) {
        if self.is_first_upload_done
            || self.first_upload_check.is_some()
            || !self.is_running
            || !self.has_completed_read
            || !self.is_relay_welcomed
            || self.relay_check_at.is_some_and(|at| Instant::now() < at)
        {
            return;
        }

        let checked_keys: Vec<String> = self.waiting_keys.iter().cloned().collect();
        let stored_entries: Vec<Arc<RawMatch>> = checked_keys
            .iter()
            .filter_map(|key| self.store.get(key))
            .cloned()
            .collect();
        let candidates = lock(&self.layer).select_automatic_uploads(stored_entries, Utc::now());

        // The channel removes the entries while the program is off, and the
        // relay service refuses the check
        if let Some(range) = find_time_range(&candidates)
            && !self.current_channel_state().is_program_turned_off()
        {
            self.first_upload_check = Some(FirstUploadCheck {
                relay_check: KeyCheck::spawn(
                    &self.channel,
                    range,
                    self.timings.key_request_timeout,
                ),
                checked_keys,
                candidates,
            });
            return;
        }

        self.finish_first_upload(&checked_keys, candidates).await;
    }

    async fn handle_first_upload_keys(&mut self, keys: Result<RelayKeys, JoinError>) {
        let Some(check) = self.first_upload_check.take() else {
            return;
        };
        // Without a connection, no entry goes up either. The next read after
        // the delay tries again.
        let Some(relay_keys) = keys.ok().flatten() else {
            self.relay_check_at = Some(Instant::now() + self.timings.relay_check_retry_delay);
            return;
        };

        let missing_entries =
            lock(&self.layer).select_first_uploads(check.candidates, &relay_keys, Utc::now());
        self.finish_first_upload(&check.checked_keys, missing_entries)
            .await;
    }

    async fn finish_first_upload(
        &mut self,
        checked_keys: &[String],
        missing_entries: Vec<Arc<RawMatch>>,
    ) {
        for key in checked_keys {
            self.waiting_keys.remove(key);
        }
        self.is_first_upload_done = true;
        self.enqueue(missing_entries, UploadKind::Automatic).await;

        // The new lines of the reads during the check
        let later_entries: Vec<Arc<RawMatch>> = self
            .waiting_keys
            .drain()
            .filter_map(|key| self.store.get(&key).cloned())
            .collect();
        let automatic_uploads =
            lock(&self.layer).select_automatic_uploads(later_entries, Utc::now());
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

                let sendable = self
                    .outbox
                    .take_sendable(space, &lock(&self.layer), Utc::now());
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
            if let Some(relay_state) = relay_upload_state(&state)
                && relay_state != self.relay_state
            {
                self.relay_state = relay_state;
                let now = Utc::now();
                self.update_layer(|layer| layer.set_relay_state(relay_state, now));
            }
        }

        // No entry goes up: the runtime does not keep them for the upload
        if state.status == ChannelStatus::Ended {
            self.waiting_keys.clear();
            self.outbox.clear();
        }

        self.channel_state = state;
        self.run_first_upload().await;
        self.flush_outbox().await;
    }

    async fn handle_channel_event(&mut self, event: ChannelEvent) {
        match event {
            ChannelEvent::EntriesAccepted { entry_count, .. } => {
                let settled = self.ledger.settle(entry_count);
                self.uploads.entry_count = self
                    .uploads
                    .entry_count
                    .saturating_add(u64::try_from(entry_count).unwrap_or(u64::MAX));
                self.uploads.last_upload_at = Some(Utc::now());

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
            ChannelEvent::EntriesDropped { entry_count, .. } => {
                self.ledger.settle(entry_count);
            }
            ChannelEvent::ProgramTurnedOff => {
                self.handle_program_turned_off().await;
                return;
            }
        }

        self.flush_outbox().await;
    }

    /// The switch removes the live periods also when the runtime did not see
    /// the state with `program_turned_off`. Then the relay state follows the
    /// current state of the channel again, because the channel can already
    /// be connected again.
    async fn handle_program_turned_off(&mut self) {
        if !self.is_running {
            return;
        }

        self.relay_state = RelayUploadState::Stopped;
        let now = Utc::now();
        self.update_layer(|layer| layer.set_relay_state(RelayUploadState::Stopped, now));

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
        if !self.is_running {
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
        if failed_file_count > 0 {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::ReadFailed,
            };
            return;
        }

        let is_above_memory_limit = self.store.pruned_until().is_some_and(|pruned_until| {
            let pruned_until = DateTime::parse_from_rfc3339(pruned_until).ok();
            match (window.start, pruned_until) {
                (Some(start), Some(pruned_until)) => start <= pruned_until,
                _ => true,
            }
        });
        if is_above_memory_limit {
            self.older = OlderEntriesStage::Failed {
                id,
                error: OlderEntriesError::TooManyEntries,
            };
            return;
        }

        let entries = lock(&self.layer).select_older_entries(
            self.store.values().cloned(),
            &window,
            Utc::now(),
        );
        self.older = match find_time_range(&entries) {
            Some(range) => OlderEntriesStage::CheckingRelay {
                id,
                window,
                relay_check: KeyCheck::spawn(
                    &self.channel,
                    range,
                    self.timings.key_request_timeout,
                ),
                entries,
            },
            None => OlderEntriesStage::WaitingForConfirmation {
                id,
                window,
                entries,
                counts_by_type: BTreeMap::new(),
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

        let entries = lock(&self.layer).select_permitted_uploads(entries);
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
