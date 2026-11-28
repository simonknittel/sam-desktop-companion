//! The state of the program: the settings, the login and the runtime of the
//! signed-in citizen. The windows and the tray show it and call its commands.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;

use companion_core::channel::{ChannelStatus, ConnectionTokenError};
use companion_core::log_file::{EntryWindow, find_installation_folder};
use companion_core::login::{
    LogOutError, Login, LoginDefinitions, LoginError, LoginState, LoginStatus, SignedInIdentity,
};
use companion_core::protocol::RuntimeVersion;
use companion_core::runtime::{
    OlderEntriesRequestId, RuntimeCommand, RuntimeConfiguration, RuntimeHandle, RuntimeSnapshot,
};
use companion_core::settings::{
    SamAddress, Settings, SettingsFile, SettingsFolder, WindowPlacement,
};
use gpui_kit::{App, AppContext as _, Context, Entity, Global, PathPromptOptions, Task};
use tokio::task::JoinError;

use crate::autostart::AutostartEntry;
use crate::background_notification;
use crate::tokio_bridge::{self, TokioTask};

/// After a failed request of the citizen, for example without a network
const PREPARATION_RETRY_DELAY: Duration = Duration::from_secs(30);

/// The runtime writes its last values at a quit
const QUIT_TIMEOUT: Duration = Duration::from_secs(3);

pub struct ProgramStart {
    pub address: SamAddress,
    pub login_definitions: LoginDefinitions,
    pub settings_folder: SettingsFolder,
    pub settings_file: SettingsFile,
    pub settings: Settings,
    pub runtime_version: RuntimeVersion,
}

/// Why the runtime of the signed-in citizen does not run
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreparationProblem {
    /// SAM did not answer. The program tries again.
    NotReachable,
    /// SAM refused the citizen, for example without the permission. The
    /// program tries again.
    AccessDenied,
    /// A defect of the program
    NotStarted,
}

/// The connection of the runtime to SAM, in the title bar and in the
/// tooltip of the tray icon
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionState {
    Connected,
    /// Also while the program prepares the runtime, and while the channel
    /// waits for a reconnect
    Connecting,
    /// The notes above the tabs tell why
    NotConnected,
}

/// Why the selected folder did not change the installation folder
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderSelectionProblem {
    DialogNotOpened,
    /// The selected folder is not in an installation folder of Star
    /// Citizen. The previous folder stays.
    NoInstallationFolder,
}

enum PreparationError {
    Identity(ConnectionTokenError),
    /// The diagnostics log tells why
    NotStarted,
}

enum RuntimeSlot {
    None,
    /// The program asks SAM for the citizen of the sign-in, then starts the
    /// runtime
    Preparing {
        _task: Task<()>,
    },
    Failed {
        problem: PreparationProblem,
        _retry: Option<Task<()>>,
    },
    Ready(Box<ActiveRuntime>),
}

struct ActiveRuntime {
    citizen_id: String,
    handle: RuntimeHandle,
    snapshot: RuntimeSnapshot,
    _snapshot_task: Task<()>,
}

/// A login that waits for the browser. Its task ends by itself, also after
/// the state `SignedIn`: the login saves the refresh token after that state.
pub struct LoginAttempt {
    /// None until the program opened the browser
    pub authorize_url: Option<String>,
    pub is_browser_started: bool,
    _task: Task<()>,
}

struct LoginStarted {
    authorize_url: String,
    is_browser_started: bool,
}

pub struct Companion {
    address: SamAddress,
    settings_folder: SettingsFolder,
    settings_file: SettingsFile,
    settings: Settings,
    is_settings_save_failed: bool,
    runtime_version: RuntimeVersion,
    login: Option<Login>,
    login_state: LoginState,
    login_attempt: Option<LoginAttempt>,
    login_error: Option<LoginError>,
    log_out_error: Option<LogOutError>,
    is_logging_out: bool,
    runtime: RuntimeSlot,
    is_autostart_failed: bool,
    folder_selection_problem: Option<FolderSelectionProblem>,
    is_quitting: bool,
    /// A notification of the first run in the background is on its way
    is_background_notification_pending: bool,
    /// See `wait_for_login`
    login_waiters: Vec<tokio::sync::oneshot::Sender<()>>,
    /// See `remember_window_placement`
    is_window_placement_unsaved: bool,
    _login_task: Task<()>,
}

/// The companion of the program, for the actions of the tray
pub struct GlobalCompanion(pub Entity<Companion>);

impl Global for GlobalCompanion {}

impl Companion {
    pub fn new(start: ProgramStart, cx: &mut Context<Self>) -> Self {
        let address = start.address.clone();
        let opened_login = tokio_bridge::spawn(cx, Login::open(address, start.login_definitions));
        let login_task = cx.spawn(async move |this, cx| {
            let Ok(login) = opened_login.await else {
                // The drop tells the waiting code that the sign-in stays
                // unknown
                let _ = this.update(cx, |companion, _| companion.login_waiters.clear());
                return;
            };
            let mut state = login.state();
            let is_stored = this
                .update(cx, |companion, _| companion.login = Some(login))
                .is_ok();
            if !is_stored {
                return;
            }
            loop {
                let current_state = state.borrow_and_update().clone();
                let is_updated = this
                    .update(cx, |companion, cx| {
                        companion.handle_login_state(current_state, cx);
                    })
                    .is_ok();
                if !is_updated || state.changed().await.is_err() {
                    return;
                }
            }
        });

        let companion = Self {
            address: start.address,
            settings_folder: start.settings_folder,
            settings_file: start.settings_file,
            settings: start.settings,
            is_settings_save_failed: false,
            runtime_version: start.runtime_version,
            login: None,
            login_state: LoginState::default(),
            login_attempt: None,
            login_error: None,
            log_out_error: None,
            is_logging_out: false,
            runtime: RuntimeSlot::None,
            is_autostart_failed: false,
            folder_selection_problem: None,
            is_quitting: false,
            is_background_notification_pending: false,
            login_waiters: Vec::new(),
            is_window_placement_unsaved: false,
            _login_task: login_task,
        };
        if companion.settings.starts_with_system {
            companion.write_autostart_entry_again(cx);
        }
        companion
    }

    pub fn address(&self) -> &SamAddress {
        &self.address
    }

    /// It contains the name of the user: show it only in the window, and
    /// do not write it into a log
    pub fn settings_folder_path(&self) -> &Path {
        self.settings_folder.path()
    }

    /// False while the program reads the sign-in from the credential store
    pub fn is_login_ready(&self) -> bool {
        self.login.is_some()
    }

    pub fn login_state(&self) -> &LoginState {
        &self.login_state
    }

    pub fn is_signed_in(&self) -> bool {
        self.login_state.status == LoginStatus::SignedIn
    }

    /// Signed in and with an installation folder: the window shows the tabs
    /// instead of the onboarding
    pub fn is_set_up(&self) -> bool {
        self.is_signed_in() && self.settings.installation_folder.is_some()
    }

    /// None before the setup is done
    pub fn connection_state(&self) -> Option<ConnectionState> {
        if !self.is_set_up() {
            return None;
        }
        Some(match &self.runtime {
            RuntimeSlot::Ready(runtime) => match runtime.snapshot.channel.status {
                ChannelStatus::Connected => ConnectionState::Connected,
                ChannelStatus::Ended => ConnectionState::NotConnected,
                ChannelStatus::Idle
                | ChannelStatus::Connecting
                | ChannelStatus::WaitingForReconnect => ConnectionState::Connecting,
            },
            RuntimeSlot::Failed { .. } => ConnectionState::NotConnected,
            RuntimeSlot::None | RuntimeSlot::Preparing { .. } => ConnectionState::Connecting,
        })
    }

    pub fn identity(&self) -> Option<&SignedInIdentity> {
        self.login_state.identity.as_ref()
    }

    pub fn login_attempt(&self) -> Option<&LoginAttempt> {
        self.login_attempt.as_ref()
    }

    pub fn login_error(&self) -> Option<&LoginError> {
        self.login_error.as_ref()
    }

    pub fn log_out_error(&self) -> Option<LogOutError> {
        self.log_out_error
    }

    pub fn is_logging_out(&self) -> bool {
        self.is_logging_out
    }

    pub fn snapshot(&self) -> Option<&RuntimeSnapshot> {
        match &self.runtime {
            RuntimeSlot::Ready(runtime) => Some(&runtime.snapshot),
            RuntimeSlot::None | RuntimeSlot::Preparing { .. } | RuntimeSlot::Failed { .. } => None,
        }
    }

    pub fn preparation_problem(&self) -> Option<PreparationProblem> {
        match &self.runtime {
            RuntimeSlot::Failed { problem, .. } => Some(*problem),
            RuntimeSlot::None | RuntimeSlot::Preparing { .. } | RuntimeSlot::Ready(_) => None,
        }
    }

    pub fn starts_with_system(&self) -> bool {
        self.settings.starts_with_system
    }

    pub fn is_autostart_failed(&self) -> bool {
        self.is_autostart_failed
    }

    pub fn is_settings_save_failed(&self) -> bool {
        self.is_settings_save_failed
    }

    pub fn folder_selection_problem(&self) -> Option<FolderSelectionProblem> {
        self.folder_selection_problem
    }

    /// The installation folder of the settings. The snapshot tells what the
    /// runtime reads.
    pub fn installation_folder(&self) -> Option<&Path> {
        self.settings.installation_folder.as_deref()
    }

    fn save_settings(&mut self) {
        let result = self.settings_file.save(&self.settings);
        if let Err(error) = &result {
            tracing::warn!(%error, "the settings were not saved");
        }
        self.is_settings_save_failed = result.is_err();
    }

    /// Ready when the program read the sign-in from the credential store,
    /// thus `is_set_up` tells the state. An error: the sign-in stays
    /// unknown.
    pub fn wait_for_login(&mut self) -> tokio::sync::oneshot::Receiver<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        // The login task sets the first state right after the login, in the
        // same turn of the executor
        if self.is_login_ready() {
            let _ = sender.send(());
        } else {
            self.login_waiters.push(sender);
        }
        receiver
    }

    fn handle_login_state(&mut self, state: LoginState, cx: &mut Context<Self>) {
        let is_signed_in = state.status == LoginStatus::SignedIn;
        self.login_state = state;
        for waiter in self.login_waiters.drain(..) {
            let _ = waiter.send(());
        }

        if is_signed_in {
            self.login_error = None;
            let changed_citizen = match (&self.runtime, self.login_state.identity.as_ref()) {
                (RuntimeSlot::Ready(runtime), Some(identity)) => {
                    runtime.citizen_id != identity.citizen_id
                }
                _ => false,
            };
            if changed_citizen {
                tracing::info!("the citizen of the sign-in changed: the runtime starts again");
                self.end_runtime(cx);
            }
            if matches!(self.runtime, RuntimeSlot::None) {
                self.prepare_runtime(cx);
            }
        } else {
            self.end_runtime(cx);
        }
        cx.notify();
    }

    fn prepare_runtime(&mut self, cx: &mut Context<Self>) {
        let Some(login) = &self.login else {
            return;
        };
        let token_source = login.connection_token_source(self.settings.runtime_id.clone());
        let settings_folder = self.settings_folder.path().to_path_buf();
        let runtime_id = self.settings.runtime_id.clone();
        let runtime_version = self.runtime_version.clone();
        let installation_folder = self.settings.installation_folder.clone();
        let preparation = tokio_bridge::spawn(cx, async move {
            let identity = token_source
                .request_identity()
                .await
                .map_err(PreparationError::Identity)?;
            let configuration = RuntimeConfiguration {
                settings_folder,
                citizen_id: identity.citizen_id.clone(),
                runtime_id,
                runtime_version,
                installation_folder,
                timings: None,
            };
            // The load of the patterns and the check of the installation
            // folder block the thread, for example for some seconds with a
            // network drive
            let spawned = tokio::task::spawn_blocking(move || {
                RuntimeHandle::spawn(configuration, token_source)
            })
            .await;
            match spawned {
                Ok(Ok(handle)) => Ok((identity, handle)),
                Ok(Err(error)) => {
                    tracing::error!(%error, "the runtime did not start");
                    Err(PreparationError::NotStarted)
                }
                Err(_) => Err(PreparationError::NotStarted),
            }
        });
        let task = cx.spawn(async move |this, cx| {
            let result = preparation.await;
            let _ = this.update(cx, |companion, cx| {
                companion.finish_runtime_preparation(result, cx);
            });
        });
        self.runtime = RuntimeSlot::Preparing { _task: task };
    }

    fn finish_runtime_preparation(
        &mut self,
        result: Result<Result<(SignedInIdentity, RuntimeHandle), PreparationError>, JoinError>,
        cx: &mut Context<Self>,
    ) {
        let problem = match result {
            Ok(Ok((identity, handle))) => {
                self.use_runtime(identity.citizen_id, handle, cx);
                cx.notify();
                return;
            }
            // The state of the login tells it
            Ok(Err(PreparationError::Identity(ConnectionTokenError::SessionEnded))) => {
                self.runtime = RuntimeSlot::None;
                cx.notify();
                return;
            }
            Ok(Err(PreparationError::NotStarted)) => {
                self.runtime = RuntimeSlot::Failed {
                    problem: PreparationProblem::NotStarted,
                    _retry: None,
                };
                cx.notify();
                return;
            }
            Ok(Err(PreparationError::Identity(ConnectionTokenError::AccessDenied))) => {
                PreparationProblem::AccessDenied
            }
            Ok(Err(PreparationError::Identity(
                ConnectionTokenError::Temporary | ConnectionTokenError::NoRelay,
            )))
            | Err(_) => PreparationProblem::NotReachable,
        };
        tracing::info!(?problem, "the citizen of the sign-in is not known");

        let retry = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(PREPARATION_RETRY_DELAY)
                .await;
            let _ = this.update(cx, |companion, cx| {
                if companion.is_signed_in() {
                    companion.prepare_runtime(cx);
                    cx.notify();
                }
            });
        });
        self.runtime = RuntimeSlot::Failed {
            problem,
            _retry: Some(retry),
        };
        cx.notify();
    }

    fn use_runtime(&mut self, citizen_id: String, handle: RuntimeHandle, cx: &mut Context<Self>) {
        let mut snapshots = handle.snapshot();
        let snapshot = snapshots.borrow_and_update().clone();
        // The runtime always runs after the setup. The owner can select a
        // folder while the runtime starts.
        if let Some(folder) = &self.settings.installation_folder {
            if snapshot.installation_folder.path() != Some(folder) {
                let _ = handle.send(RuntimeCommand::SelectInstallationFolder(folder.clone()));
            }
            let _ = handle.send(RuntimeCommand::Start);
        }

        let snapshot_task = cx.spawn(async move |this, cx| {
            while snapshots.changed().await.is_ok() {
                let snapshot = snapshots.borrow_and_update().clone();
                if this
                    .update(cx, |companion, cx| companion.apply_snapshot(snapshot, cx))
                    .is_err()
                {
                    return;
                }
            }
        });
        tracing::info!("the runtime started");
        self.runtime = RuntimeSlot::Ready(Box::new(ActiveRuntime {
            citizen_id,
            handle,
            snapshot,
            _snapshot_task: snapshot_task,
        }));
    }

    fn apply_snapshot(&mut self, snapshot: RuntimeSnapshot, cx: &mut Context<Self>) {
        let RuntimeSlot::Ready(runtime) = &mut self.runtime else {
            return;
        };
        runtime.snapshot = snapshot;
        cx.notify();
    }

    /// A stop without a continuation of the live period, then the quit.
    /// The setting of the start stays: the next sign-in starts the runtime
    /// again.
    fn end_runtime(&mut self, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.runtime, RuntimeSlot::None);
        if let RuntimeSlot::Ready(runtime) = previous {
            let handle = runtime.handle;
            let _ = handle.send(RuntimeCommand::Stop);
            tokio_bridge::spawn_detached(cx, async move { handle.quit().await });
            tracing::info!("the runtime ended");
        }
    }

    fn send(&self, command: RuntimeCommand) {
        if let RuntimeSlot::Ready(runtime) = &self.runtime {
            // The task ends only after a quit
            let _ = runtime.handle.send(command);
        }
    }

    /// The owner can select the installation folder or a folder in it
    /// (see `find_installation_folder`)
    pub fn select_installation_folder(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Ordner wählen".into()),
        });
        self.folder_selection_problem = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let selected = match paths.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(_)) | Err(_) => {
                    tracing::warn!("the folder dialog did not open");
                    let _ = this.update(cx, |companion, cx| {
                        companion.folder_selection_problem =
                            Some(FolderSelectionProblem::DialogNotOpened);
                        cx.notify();
                    });
                    return;
                }
            };
            let Some(selected) = selected else {
                return;
            };
            let installation_folder = cx
                .background_executor()
                .spawn(async move { find_installation_folder(&selected) })
                .await;
            let _ = this.update(cx, |companion, cx| {
                match installation_folder {
                    Some(folder) => companion.use_installation_folder(folder),
                    None => {
                        tracing::info!("the selected folder is not in an installation folder");
                        companion.folder_selection_problem =
                            Some(FolderSelectionProblem::NoInstallationFolder);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Also without a runtime, for example before the sign-in. The runtime
    /// gets the folder at its start.
    fn use_installation_folder(&mut self, folder: PathBuf) {
        self.send(RuntimeCommand::SelectInstallationFolder(folder.clone()));
        // A start without a folder kept the runtime stopped
        self.send(RuntimeCommand::Start);
        self.settings.installation_folder = Some(folder);
        self.save_settings();
    }

    pub fn set_log_entry_types(&mut self, entry_types: Vec<String>, is_on: bool) {
        self.send(RuntimeCommand::SetLogEntryTypes { entry_types, is_on });
    }

    pub fn prepare_older_entries(&mut self, window: EntryWindow) {
        self.send(RuntimeCommand::PrepareOlderEntries(window));
    }

    pub fn confirm_older_entries(&mut self, request_id: OlderEntriesRequestId) {
        self.send(RuntimeCommand::ConfirmOlderEntries(request_id));
    }

    pub fn cancel_older_entries(&mut self) {
        self.send(RuntimeCommand::CancelOlderEntries);
    }

    pub fn keeps_running_in_tray(&self) -> bool {
        self.settings.keeps_running_in_tray
    }

    /// The main window at its last close
    pub fn main_window_placement(&self) -> Option<WindowPlacement> {
        self.settings.main_window
    }

    /// Only in memory: `save_window_placement` writes it when the window
    /// closes or the program quits, not at each move
    pub fn remember_window_placement(&mut self, placement: WindowPlacement) {
        if self.settings.main_window != Some(placement) {
            self.settings.main_window = Some(placement);
            self.is_window_placement_unsaved = true;
        }
    }

    pub fn save_window_placement(&mut self) {
        if std::mem::take(&mut self.is_window_placement_unsaved) {
            self.save_settings();
        }
    }

    pub fn set_keeps_running_in_tray(
        &mut self,
        keeps_running_in_tray: bool,
        cx: &mut Context<Self>,
    ) {
        self.settings.keeps_running_in_tray = keeps_running_in_tray;
        self.save_settings();
        cx.notify();
    }

    /// Tells the owner with a notification of the operating system that the
    /// program runs in the background, only the first time. A failed
    /// notification is tried again at the next run in the background.
    /// `settings_url`: a click on the notification opens it, on Windows
    pub fn notify_background_run(&mut self, settings_url: Option<String>, cx: &mut Context<Self>) {
        if self.settings.background_notification_shown_at.is_some()
            || self.is_background_notification_pending
        {
            return;
        }
        self.is_background_notification_pending = true;
        let address = self.address.clone();
        let settings_folder = self.settings_folder.path().to_path_buf();
        let shown = cx.background_spawn(async move {
            background_notification::show(&address, &settings_folder, settings_url.as_deref())
        });
        cx.spawn(async move |this, cx| {
            let result = shown.await;
            let _ = this.update(cx, |companion, _| {
                companion.is_background_notification_pending = false;
                match result {
                    Ok(()) => {
                        companion.settings.background_notification_shown_at = Some(Utc::now());
                        companion.save_settings();
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the notification of the run in the background did not show");
                    }
                }
            });
        })
        .detach();
    }

    pub fn set_starts_with_system(&mut self, starts_with_system: bool, cx: &mut Context<Self>) {
        let address = self.address.clone();
        let change = cx.background_spawn(async move {
            let entry = AutostartEntry::for_address(&address)?;
            if starts_with_system {
                entry.write()
            } else {
                entry.remove()
            }
        });
        cx.spawn(async move |this, cx| {
            let result = change.await;
            let _ = this.update(cx, |companion, cx| {
                match result {
                    Ok(()) => {
                        companion.settings.starts_with_system = starts_with_system;
                        companion.save_settings();
                        companion.is_autostart_failed = false;
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the autostart entry was not changed");
                        companion.is_autostart_failed = true;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn write_autostart_entry_again(&self, cx: &mut Context<Self>) {
        let address = self.address.clone();
        let write = cx.background_spawn(async move {
            AutostartEntry::for_address(&address).and_then(|entry| entry.write())
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = write.await {
                tracing::warn!(%error, "the autostart entry was not written again");
                let _ = this.update(cx, |companion, cx| {
                    companion.is_autostart_failed = true;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub fn log_in(&mut self, cx: &mut Context<Self>) {
        let Some(login) = self.login.clone() else {
            return;
        };
        self.login_error = None;
        self.log_out_error = None;

        let (started_sender, started_receiver) = tokio::sync::oneshot::channel();
        let login_run: TokioTask<Result<(), LoginError>> = tokio_bridge::spawn(cx, async move {
            let pending = login.start_log_in().await?;
            let _ = started_sender.send(LoginStarted {
                authorize_url: pending.authorize_url().to_owned(),
                is_browser_started: pending.is_browser_started(),
            });
            pending.finish().await
        });
        let task = cx.spawn(async move |this, cx| {
            if let Ok(started) = started_receiver.await {
                let _ = this.update(cx, |companion, cx| {
                    if let Some(attempt) = &mut companion.login_attempt {
                        attempt.authorize_url = Some(started.authorize_url);
                        attempt.is_browser_started = started.is_browser_started;
                    }
                    cx.notify();
                });
            }
            let result = login_run.await;
            let _ = this.update(cx, |companion, cx| {
                companion.login_attempt = None;
                match result {
                    Ok(Err(LoginError::Replaced | LoginError::AlreadySignedIn)) | Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        tracing::warn!(%error, "the sign-in failed");
                        companion.login_error = Some(error);
                    }
                    // Only a cancel of the login stops the task
                    Err(_) => {}
                }
                cx.notify();
            });
        });
        self.login_attempt = Some(LoginAttempt {
            authorize_url: None,
            is_browser_started: true,
            _task: task,
        });
        cx.notify();
    }

    /// The drop of the task stops the login
    pub fn cancel_log_in(&mut self, cx: &mut Context<Self>) {
        self.login_attempt = None;
        cx.notify();
    }

    pub fn log_out(&mut self, cx: &mut Context<Self>) {
        let Some(login) = self.login.clone() else {
            return;
        };
        self.is_logging_out = true;
        self.log_out_error = None;
        let log_out = tokio_bridge::spawn(cx, async move { login.log_out().await });
        cx.spawn(async move |this, cx| {
            let result = log_out.await;
            let _ = this.update(cx, |companion, cx| {
                companion.is_logging_out = false;
                companion.log_out_error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error),
                    Err(_) => Some(LogOutError::NotRevoked),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Quits the runtime, so that a next start within 30 seconds continues
    /// the live period, and then the program
    pub fn quit_program(&mut self, cx: &mut Context<Self>) {
        if self.is_quitting {
            return;
        }
        self.is_quitting = true;
        self.save_window_placement();
        let handle = self.take_runtime_handle();
        let quit = tokio_bridge::spawn(cx, async move {
            if let Some(handle) = handle {
                let _ = tokio::time::timeout(QUIT_TIMEOUT, handle.quit()).await;
            }
        });
        cx.spawn(async move |_, cx| {
            let _ = quit.await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// For a quit that the program did not start, for example at the end of
    /// the session of the operating system
    pub fn take_runtime_handle(&mut self) -> Option<RuntimeHandle> {
        match std::mem::replace(&mut self.runtime, RuntimeSlot::None) {
            RuntimeSlot::Ready(runtime) => Some(runtime.handle),
            other => {
                self.runtime = other;
                None
            }
        }
    }
}

pub fn companion(cx: &App) -> Entity<Companion> {
    cx.global::<GlobalCompanion>().0.clone()
}
