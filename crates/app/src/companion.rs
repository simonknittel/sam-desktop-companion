//! The state of the program: the settings, the login and the runtime of the
//! signed-in citizen. The windows and the tray show it and call its commands.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Utc;

use companion_core::channel::{ChannelCloseReason, ChannelStatus, ConnectionTokenError};
use companion_core::grpc::{
    DEFAULT_GAME_GRPC_ADDRESS, GameTelemetryPassphrase, PassphraseNotValidError,
};
use companion_core::log_file::{EntryWindow, find_installation_folder};
use companion_core::login::{
    CredentialStoreError, LogOutError, Login, LoginError, LoginState, LoginStatus,
    SignedInIdentity, load_game_telemetry_passphrase, save_game_telemetry_passphrase,
};
use companion_core::protocol::{RelayCloseReason, RuntimeVersion};
use companion_core::runtime::{
    OlderEntriesRequestId, RuntimeCommand, RuntimeConfiguration, RuntimeHandle, RuntimeSnapshot,
};
use companion_core::settings::{
    SamAddress, Settings, SettingsFile, SettingsFolder, WindowPlacement,
};
use companion_core::update::ReleaseVersion;
use gpui_kit::{
    App, AppContext as _, Context, Entity, EventEmitter, Global, PathPromptOptions, Task,
};

use crate::autostart;
use crate::notification::{self, Notification};
use crate::texts::shown_close_reason;
use crate::third_party_licenses;
use crate::tokio_bridge::{self, TokioTask};
use crate::url_scheme::UrlScheme;

/// After a failed request of the citizen, for example without a network
const PREPARATION_RETRY_DELAY: Duration = Duration::from_secs(30);

/// The runtime writes its last values at a quit
const QUIT_TIMEOUT: Duration = Duration::from_secs(3);

pub struct ProgramStart {
    pub address: SamAddress,
    /// With the sign-in of the credential store
    pub login: Login,
    pub settings_folder: SettingsFolder,
    pub settings_file: SettingsFile,
    pub settings: Settings,
    pub runtime_version: RuntimeVersion,
    /// None when the shared definitions have no valid open URL
    pub url_scheme: Option<UrlScheme>,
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

/// The connection of the runtime to SAM, in the section "Konto" and in the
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

/// Where the passphrase of Game Telemetry is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassphraseStorage {
    /// The program reads the credential store
    Loading,
    /// In the credential store of the operating system, or no passphrase
    Stored,
    /// The program writes the passphrase into the credential store
    Saving,
    /// The credential store is not available or did not save the
    /// passphrase. The passphrase lasts only until the program ends.
    MemoryOnly,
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

/// A started runtime, and the passphrase of its configuration
struct PreparedRuntime {
    identity: SignedInIdentity,
    handle: RuntimeHandle,
    passphrase: Option<GameTelemetryPassphrase>,
}

/// A login that waits for the browser. Its task ends by itself, also after
/// the state `SignedIn`: the login saves the refresh token after that state.
pub struct LoginAttempt {
    /// The authorize URL when the program could not open the browser: then
    /// the owner opens it by hand
    pub manual_url: Option<String>,
    _task: Task<()>,
}

pub struct Companion {
    address: SamAddress,
    settings_folder: SettingsFolder,
    settings_file: SettingsFile,
    settings: Settings,
    is_settings_save_failed: bool,
    runtime_version: RuntimeVersion,
    url_scheme: Option<UrlScheme>,
    login: Login,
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
    /// See `remember_window_placement`
    is_window_placement_unsaved: bool,
    /// The passphrase of Game Telemetry. The runtime gets it at its start
    /// and after each change. Do not write it into a log.
    game_telemetry_passphrase: Option<GameTelemetryPassphrase>,
    passphrase_storage: PassphraseStorage,
    /// The load or the save of the passphrase
    _passphrase_task: Option<Task<()>>,
    /// The notices of the third-party licenses are on their way to the
    /// browser
    is_opening_third_party_licenses: bool,
    is_third_party_licenses_failed: bool,
    _login_task: Task<()>,
}

/// The sign-in ended, for example after a sign-out in SAM
pub struct SignInEnded;

impl EventEmitter<SignInEnded> for Companion {}

/// The relay refused this version of the program
pub struct UpdateNecessary;

impl EventEmitter<UpdateNecessary> for Companion {}

fn is_update_necessary(snapshot: &RuntimeSnapshot) -> bool {
    shown_close_reason(&snapshot.channel)
        == Some(ChannelCloseReason::Relay(RelayCloseReason::UpdateNecessary))
}

/// The companion of the program, for the actions of the tray
pub struct GlobalCompanion(pub Entity<Companion>);

impl Global for GlobalCompanion {}

impl Companion {
    pub fn new(start: ProgramStart, cx: &mut Context<Self>) -> Self {
        let mut state = start.login.state();
        let first_state = state.borrow_and_update().clone();
        let login_task = cx.spawn(async move |this, cx| {
            while state.changed().await.is_ok() {
                let current_state = state.borrow_and_update().clone();
                let is_updated = this.update(cx, |companion, cx| {
                    companion.handle_login_state(current_state, cx);
                });
                if is_updated.is_err() {
                    return;
                }
            }
        });

        let mut companion = Self {
            address: start.address,
            settings_folder: start.settings_folder,
            settings_file: start.settings_file,
            settings: start.settings,
            is_settings_save_failed: false,
            runtime_version: start.runtime_version,
            url_scheme: start.url_scheme,
            login: start.login,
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
            is_window_placement_unsaved: false,
            game_telemetry_passphrase: None,
            passphrase_storage: PassphraseStorage::Loading,
            _passphrase_task: None,
            is_opening_third_party_licenses: false,
            is_third_party_licenses_failed: false,
            _login_task: login_task,
        };
        companion.load_game_telemetry_passphrase(cx);
        companion.handle_login_state(first_state, cx);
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

    /// The relay refused this version, and the note of the close reason
    /// shows it
    pub fn is_update_necessary(&self) -> bool {
        self.snapshot().is_some_and(is_update_necessary)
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

    /// The last click on "Lizenzen" did not open the notices
    pub fn is_third_party_licenses_failed(&self) -> bool {
        self.is_third_party_licenses_failed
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

    fn handle_login_state(&mut self, state: LoginState, cx: &mut Context<Self>) {
        let was_signed_in = self.is_signed_in();
        let is_signed_in = state.status == LoginStatus::SignedIn;
        self.login_state = state;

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
            if was_signed_in {
                cx.emit(SignInEnded);
            }
        }
        cx.notify();
    }

    fn prepare_runtime(&mut self, cx: &mut Context<Self>) {
        let token_source = self
            .login
            .connection_token_source(self.settings.runtime_id.clone());
        let settings_folder = self.settings_folder.path().to_path_buf();
        let runtime_id = self.settings.runtime_id.clone();
        let runtime_version = self.runtime_version.clone();
        let installation_folder = self.settings.installation_folder.clone();
        let passphrase = self.game_telemetry_passphrase.clone();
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
                default_grpc_address: DEFAULT_GAME_GRPC_ADDRESS,
                game_telemetry_passphrase: passphrase.clone(),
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
                Ok(Ok(handle)) => Ok(PreparedRuntime {
                    identity,
                    handle,
                    passphrase,
                }),
                Ok(Err(error)) => {
                    tracing::error!(%error, "the runtime did not start");
                    Err(PreparationError::NotStarted)
                }
                Err(_) => {
                    tracing::error!("the start of the runtime stopped with a panic");
                    Err(PreparationError::NotStarted)
                }
            }
        });
        let task = cx.spawn(async move |this, cx| {
            // A panic of the preparation is a defect like a failed start
            let result = preparation.await.unwrap_or_else(|_| {
                tracing::error!("the preparation of the runtime stopped with a panic");
                Err(PreparationError::NotStarted)
            });
            let _ = this.update(cx, |companion, cx| {
                companion.finish_runtime_preparation(result, cx);
            });
        });
        self.runtime = RuntimeSlot::Preparing { _task: task };
    }

    fn finish_runtime_preparation(
        &mut self,
        result: Result<PreparedRuntime, PreparationError>,
        cx: &mut Context<Self>,
    ) {
        let problem = match result {
            Ok(prepared) => {
                self.use_runtime(prepared, cx);
                cx.notify();
                return;
            }
            // The state of the login tells it
            Err(PreparationError::Identity(ConnectionTokenError::SessionEnded)) => {
                self.runtime = RuntimeSlot::None;
                cx.notify();
                return;
            }
            Err(PreparationError::NotStarted) => {
                self.runtime = RuntimeSlot::Failed {
                    problem: PreparationProblem::NotStarted,
                    _retry: None,
                };
                cx.notify();
                return;
            }
            Err(PreparationError::Identity(ConnectionTokenError::AccessDenied)) => {
                PreparationProblem::AccessDenied
            }
            Err(PreparationError::Identity(
                ConnectionTokenError::Temporary | ConnectionTokenError::NoRelay,
            )) => PreparationProblem::NotReachable,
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

    fn use_runtime(&mut self, prepared: PreparedRuntime, cx: &mut Context<Self>) {
        let PreparedRuntime {
            identity,
            handle,
            passphrase,
        } = prepared;
        let mut snapshots = handle.snapshot();
        let snapshot = snapshots.borrow_and_update().clone();
        // The owner can select a folder while the runtime starts
        if let Some(folder) = &self.settings.installation_folder
            && snapshot.installation_folder.path() != Some(folder)
        {
            let _ = handle.send(RuntimeCommand::SelectInstallationFolder(folder.clone()));
        }
        // The passphrase can arrive while the runtime starts
        if self.game_telemetry_passphrase != passphrase {
            let _ = handle.send(RuntimeCommand::SetGameTelemetryPassphrase(
                self.game_telemetry_passphrase.clone(),
            ));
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
            citizen_id: identity.citizen_id,
            handle,
            snapshot,
            _snapshot_task: snapshot_task,
        }));
    }

    fn apply_snapshot(&mut self, snapshot: RuntimeSnapshot, cx: &mut Context<Self>) {
        let RuntimeSlot::Ready(runtime) = &mut self.runtime else {
            return;
        };
        let was_update_necessary = is_update_necessary(&runtime.snapshot);
        runtime.snapshot = snapshot;
        if !was_update_necessary && is_update_necessary(&runtime.snapshot) {
            cx.emit(UpdateNecessary);
        }
        cx.notify();
    }

    /// The quit. The next sign-in starts the runtime again.
    fn end_runtime(&mut self, cx: &mut Context<Self>) {
        let previous = std::mem::replace(&mut self.runtime, RuntimeSlot::None);
        if let RuntimeSlot::Ready(runtime) = previous {
            let handle = runtime.handle;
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
        self.settings.installation_folder = Some(folder);
        self.save_settings();
    }

    pub fn set_log_entry_types(&self, entry_types: Vec<String>, is_on: bool) {
        self.send(RuntimeCommand::SetLogEntryTypes { entry_types, is_on });
    }

    pub fn set_grpc_upload(&self, is_on: bool) {
        self.send(RuntimeCommand::SetGrpcUpload { is_on });
    }

    /// The switch "Aktionen aus SAM erlauben"
    pub fn set_game_actions(&self, is_on: bool) {
        self.send(RuntimeCommand::SetGameActions { is_on });
    }

    /// The passphrase is saved, also when it lasts only until the program
    /// ends
    pub fn has_game_telemetry_passphrase(&self) -> bool {
        self.game_telemetry_passphrase.is_some()
    }

    pub fn passphrase_storage(&self) -> PassphraseStorage {
        self.passphrase_storage
    }

    /// Reads the passphrase of the last run. Without a credential store, the
    /// owner gives the passphrase at each run.
    fn load_game_telemetry_passphrase(&mut self, cx: &mut Context<Self>) {
        let load = tokio_bridge::spawn(cx, load_game_telemetry_passphrase());
        self._passphrase_task = Some(cx.spawn(async move |this, cx| {
            let result = load.await.unwrap_or(Err(CredentialStoreError));
            let _ = this.update(cx, |companion, cx| {
                // The owner saved a passphrase while the program read the
                // store
                if companion.passphrase_storage != PassphraseStorage::Loading {
                    return;
                }
                match result {
                    Ok(passphrase) => {
                        companion.passphrase_storage = PassphraseStorage::Stored;
                        if passphrase.is_some() {
                            companion.use_game_telemetry_passphrase(passphrase);
                        }
                    }
                    Err(CredentialStoreError) => {
                        tracing::warn!(
                            "the credential store did not give the passphrase of Game Telemetry"
                        );
                        companion.passphrase_storage = PassphraseStorage::MemoryOnly;
                    }
                }
                cx.notify();
            });
        }));
    }

    /// The runtime uses the passphrase at once, also before the credential
    /// store saved it. Also the same passphrase again: the runtime tries it
    /// again, for example after the game refused it.
    pub fn save_game_telemetry_passphrase(
        &mut self,
        text: &str,
        cx: &mut Context<Self>,
    ) -> Result<(), PassphraseNotValidError> {
        let passphrase = GameTelemetryPassphrase::parse(text)?;
        self.use_game_telemetry_passphrase(Some(passphrase.clone()));
        tracing::info!("the owner gave a passphrase of Game Telemetry");

        self.passphrase_storage = PassphraseStorage::Saving;
        // The drop of an earlier task ignores its result. Its write can
        // continue in its thread.
        let save = tokio_bridge::spawn(cx, save_game_telemetry_passphrase(passphrase));
        self._passphrase_task = Some(cx.spawn(async move |this, cx| {
            let result = save.await.unwrap_or(Err(CredentialStoreError));
            let _ = this.update(cx, |companion, cx| {
                companion.passphrase_storage = match result {
                    Ok(()) => PassphraseStorage::Stored,
                    Err(CredentialStoreError) => {
                        tracing::warn!(
                            "the credential store did not save the passphrase of Game Telemetry"
                        );
                        PassphraseStorage::MemoryOnly
                    }
                };
                cx.notify();
            });
        }));
        cx.notify();
        Ok(())
    }

    fn use_game_telemetry_passphrase(&mut self, passphrase: Option<GameTelemetryPassphrase>) {
        self.send(RuntimeCommand::SetGameTelemetryPassphrase(
            passphrase.clone(),
        ));
        self.game_telemetry_passphrase = passphrase;
    }

    pub fn prepare_older_entries(&self, window: EntryWindow) {
        self.send(RuntimeCommand::PrepareOlderEntries(window));
    }

    pub fn confirm_older_entries(&self, request_id: OlderEntriesRequestId) {
        self.send(RuntimeCommand::ConfirmOlderEntries(request_id));
    }

    pub fn cancel_older_entries(&self) {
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
    /// notification is tried again at the next run in the background. On
    /// Windows, a click opens the settings URL.
    pub fn notify_background_run(&mut self, cx: &mut Context<Self>) {
        if self.settings.background_notification_shown_at.is_some()
            || self.is_background_notification_pending
        {
            return;
        }
        self.is_background_notification_pending = true;
        let settings_url = self.url_scheme.as_ref().map(UrlScheme::settings_url);
        let shown = self.show_notification(Notification::BackgroundRun, settings_url, cx);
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

    /// Tells the owner that the sign-in ended while the window was closed.
    /// The state of the login changes only once for each ended sign-in. On
    /// Windows, a click opens the window.
    pub fn notify_sign_in_ended(&self, cx: &mut Context<Self>) {
        let open_url = self.url_scheme.as_ref().map(UrlScheme::open_url);
        let shown = self.show_notification(Notification::SignInEnded, open_url, cx);
        cx.spawn(async move |_, _| {
            if let Err(error) = shown.await {
                tracing::warn!(%error, "the notification of the ended sign-in did not show");
            }
        })
        .detach();
    }

    /// Tells the owner that a new version is available while the window is
    /// closed, only once for each version. On Windows, a click opens the
    /// window with the offer.
    pub fn notify_update_available(&mut self, version: ReleaseVersion, cx: &mut Context<Self>) {
        let version_text = version.to_string();
        if self.settings.update_notification_version.as_deref() == Some(version_text.as_str()) {
            return;
        }
        self.settings.update_notification_version = Some(version_text);
        self.save_settings();
        let open_url = self.url_scheme.as_ref().map(UrlScheme::open_url);
        let shown = self.show_notification(Notification::UpdateAvailable(version), open_url, cx);
        cx.spawn(async move |_, _| {
            if let Err(error) = shown.await {
                tracing::warn!(%error, "the notification of the update did not show");
            }
        })
        .detach();
    }

    /// Tells the owner that nothing goes up until the update. The relay
    /// service refuses a version only once for each run of the runtime. On
    /// Windows, a click opens the window with the button of the update.
    pub fn notify_update_necessary(&self, cx: &mut Context<Self>) {
        let open_url = self.url_scheme.as_ref().map(UrlScheme::open_url);
        let shown = self.show_notification(Notification::UpdateNecessary, open_url, cx);
        cx.spawn(async move |_, _| {
            if let Err(error) = shown.await {
                tracing::warn!(%error, "the notification of the necessary update did not show");
            }
        })
        .detach();
    }

    fn show_notification(
        &self,
        notification: Notification,
        click_url: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<std::io::Result<()>> {
        let address = self.address.clone();
        let settings_folder = self.settings_folder.path().to_path_buf();
        cx.background_spawn(async move {
            notification::show(
                notification,
                &address,
                &settings_folder,
                click_url.as_deref(),
            )
        })
    }

    pub fn set_starts_with_system(&mut self, starts_with_system: bool, cx: &mut Context<Self>) {
        let address = self.address.clone();
        let change = cx.background_spawn(async move {
            if starts_with_system {
                autostart::write(&address)
            } else {
                autostart::remove(&address)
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

    /// Opens the notices of the third-party licenses in the default browser
    pub fn open_third_party_licenses(&mut self, cx: &mut Context<Self>) {
        if self.is_opening_third_party_licenses {
            return;
        }
        self.is_opening_third_party_licenses = true;
        let settings_folder = self.settings_folder.path().to_path_buf();
        let opened =
            cx.background_spawn(
                async move { third_party_licenses::open_in_browser(&settings_folder) },
            );
        cx.spawn(async move |this, cx| {
            let result = opened.await;
            let _ = this.update(cx, |companion, cx| {
                companion.is_opening_third_party_licenses = false;
                companion.is_third_party_licenses_failed = match result {
                    Ok(()) => false,
                    Err(error) => {
                        // The error can contain the path of the file
                        let kind = error.kind();
                        tracing::warn!(%kind, "the third-party licenses did not open");
                        true
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn write_autostart_entry_again(&self, cx: &mut Context<Self>) {
        let address = self.address.clone();
        let write = cx.background_spawn(async move { autostart::write(&address) });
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
        let login = self.login.clone();
        self.login_error = None;
        self.log_out_error = None;

        let (manual_url_sender, manual_url_receiver) = tokio::sync::oneshot::channel();
        let login_run: TokioTask<Result<(), LoginError>> = tokio_bridge::spawn(cx, async move {
            let pending = login.start_log_in().await?;
            let manual_url =
                (!pending.is_browser_started()).then(|| pending.authorize_url().to_owned());
            let _ = manual_url_sender.send(manual_url);
            pending.finish().await
        });
        let task = cx.spawn(async move |this, cx| {
            if let Ok(manual_url) = manual_url_receiver.await {
                let _ = this.update(cx, |companion, cx| {
                    if let Some(attempt) = &mut companion.login_attempt {
                        attempt.manual_url = manual_url;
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
                    // A cancel drops this task, thus only a defect of the
                    // program comes here. The owner can log in again.
                    Err(_) => tracing::error!("the task of the sign-in stopped with a panic"),
                }
                cx.notify();
            });
        });
        self.login_attempt = Some(LoginAttempt {
            manual_url: None,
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
        let login = self.login.clone();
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
                    Err(_) => {
                        tracing::error!("the sign-out stopped with a panic");
                        Some(LogOutError::NotRevoked)
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Quits the runtime, so that it ends its connection, and then the
    /// program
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
