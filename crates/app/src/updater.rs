//! The updates of the program (see `docs/updates.md`): the checks after the
//! start, every 6 hours, after the close reason "update necessary" of the
//! relay and after a click, the offer, and the installation after a click.
//! After the installation, the program quits and starts the new version
//! (see `Restart`).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use companion_core::update::{
    AvailableUpdate, CheckError, InstallError, ReleaseVersion, UpdateClient, remove_leftover_files,
};
use gpui_kit::{App, Context, Entity, EventEmitter, Global, Task};

use crate::command_line::ProgramCommand;
use crate::tokio_bridge;

/// The check after the start waits, thus it does not make the start slower
const FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);

const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckReason {
    /// The schedule, or the relay refused this version: a failure does not
    /// show
    Background,
    /// The button "Nach Updates suchen": a failure shows
    Owner,
}

/// The result of the last check that the tab "Einstellungen" shows. A
/// failed check in the background does not change it: the next check tries
/// again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckResult {
    UpToDate,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installation {
    Idle,
    Running,
    /// The diagnostics log tells why. Each error needs the same action of
    /// the owner: the download by hand.
    Failed,
}

/// A check found a version that the previous checks did not offer
pub struct UpdateFound(pub ReleaseVersion);

/// The new program file is in place: the program must start it and quit
pub struct UpdateInstalled {
    pub program_file: PathBuf,
}

pub struct Updater {
    /// None when the program does not look for updates
    client: Option<Arc<UpdateClient>>,
    /// The file that an update replaces. None: the owner downloads the new
    /// version by hand.
    program_file: Option<PathBuf>,
    is_checking: bool,
    is_owner_check: bool,
    check_result: Option<CheckResult>,
    offer: Option<AvailableUpdate>,
    installation: Installation,
    /// The program started after an update, and the window shows it until
    /// the window closes
    is_updated: bool,
    _check_task: Option<Task<()>>,
    _installation_task: Option<Task<()>>,
    _schedule: Option<Task<()>>,
}

impl EventEmitter<UpdateFound> for Updater {}
impl EventEmitter<UpdateInstalled> for Updater {}

impl Updater {
    pub fn new(
        client: Option<UpdateClient>,
        program_file: Option<PathBuf>,
        is_updated: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        if let Some(program_file) = program_file.clone() {
            remove_leftovers(program_file, cx);
        }
        let schedule = client.is_some().then(|| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(FIRST_CHECK_DELAY).await;
                loop {
                    let is_running = this
                        .update(cx, |updater, cx| updater.check(CheckReason::Background, cx))
                        .is_ok();
                    if !is_running {
                        return;
                    }
                    cx.background_executor().timer(CHECK_INTERVAL).await;
                }
            })
        });
        Self {
            client: client.map(Arc::new),
            program_file,
            is_checking: false,
            is_owner_check: false,
            check_result: None,
            offer: None,
            installation: Installation::Idle,
            is_updated,
            _check_task: None,
            _installation_task: None,
            _schedule: schedule,
        }
    }

    /// False in a debug build without the release address of a test
    pub fn looks_for_updates(&self) -> bool {
        self.client.is_some()
    }

    pub fn is_checking(&self) -> bool {
        self.is_checking
    }

    pub fn check_result(&self) -> Option<CheckResult> {
        self.check_result
    }

    pub fn offer(&self) -> Option<&AvailableUpdate> {
        self.offer.as_ref()
    }

    pub fn installation(&self) -> Installation {
        self.installation
    }

    /// False: the owner downloads the new version by hand
    pub fn can_install(&self) -> bool {
        self.program_file.is_some()
    }

    pub fn is_updated(&self) -> bool {
        self.is_updated
    }

    pub fn hide_updated_note(&mut self, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.is_updated) {
            cx.notify();
        }
    }

    pub fn check(&mut self, reason: CheckReason, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone() else {
            return;
        };
        if self.installation == Installation::Running {
            return;
        }
        if reason == CheckReason::Owner {
            self.is_owner_check = true;
            // The owner can try the installation again after the check
            if self.installation == Installation::Failed {
                self.installation = Installation::Idle;
            }
        }
        cx.notify();
        if self.is_checking {
            return;
        }

        self.is_checking = true;
        let checking = tokio_bridge::spawn(cx, async move { client.check().await });
        self._check_task = Some(cx.spawn(async move |this, cx| {
            let result = checking.await;
            let _ = this.update(cx, |updater, cx| match result {
                Ok(result) => updater.finish_check(result, cx),
                // A defect of the program: the window shows it like a failed
                // check
                Err(_) => {
                    tracing::error!("the check for updates stopped with a panic");
                    updater.finish_failed_check(cx);
                }
            });
        }));
    }

    fn finish_check(
        &mut self,
        result: Result<Option<AvailableUpdate>, CheckError>,
        cx: &mut Context<Self>,
    ) {
        let update = match result {
            Ok(update) => update,
            Err(error) => {
                match error {
                    CheckError::NotReachable => {
                        tracing::info!(%error, "the check for updates failed");
                    }
                    CheckError::Client | CheckError::Manifest(_) => {
                        tracing::warn!(%error, "the check for updates failed");
                    }
                }
                self.finish_failed_check(cx);
                return;
            }
        };
        self.is_checking = false;
        self.is_owner_check = false;
        match update {
            Some(update) => {
                let version = update.version;
                let is_new = self.offer.as_ref().map(|offer| offer.version) != Some(version);
                self.offer = Some(update);
                self.check_result = None;
                if is_new {
                    tracing::info!(%version, "a new version is available");
                    self.installation = Installation::Idle;
                    cx.emit(UpdateFound(version));
                }
            }
            None => {
                self.offer = None;
                self.check_result = Some(CheckResult::UpToDate);
            }
        }
        cx.notify();
    }

    /// A failed check shows only after a click of the owner
    fn finish_failed_check(&mut self, cx: &mut Context<Self>) {
        self.is_checking = false;
        if std::mem::take(&mut self.is_owner_check) {
            self.check_result = Some(CheckResult::Failed);
        }
        cx.notify();
    }

    /// Only after a click of the owner. Without a program file that the
    /// program can replace, the window shows the download page instead.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        let (Some(client), Some(program_file)) = (self.client.clone(), self.program_file.clone())
        else {
            return;
        };
        if self.offer.is_none() || self.installation == Installation::Running {
            return;
        }
        self.installation = Installation::Running;
        let replaced_file = program_file.clone();
        let installing =
            tokio_bridge::spawn(cx, async move { client.install(&replaced_file).await });
        self._installation_task = Some(cx.spawn(async move |this, cx| {
            let result = installing.await;
            let _ = this.update(cx, |updater, cx| match result {
                Ok(result) => updater.finish_installation(result, program_file, cx),
                Err(_) => {
                    tracing::error!("the installation of the update stopped with a panic");
                    updater.installation = Installation::Failed;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn finish_installation(
        &mut self,
        result: Result<Option<ReleaseVersion>, InstallError>,
        program_file: PathBuf,
        cx: &mut Context<Self>,
    ) {
        match result {
            // The installation stays running until the program quits
            Ok(Some(version)) => {
                tracing::info!(%version, "the update is installed: the new version starts");
                cx.emit(UpdateInstalled { program_file });
            }
            Ok(None) => {
                tracing::info!("the newest release is not newer than this program");
                self.installation = Installation::Idle;
                self.offer = None;
                self.check_result = Some(CheckResult::UpToDate);
            }
            Err(error) => {
                // The errors contain no path
                tracing::warn!(?error, "the update was not installed");
                self.installation = Installation::Failed;
            }
        }
        cx.notify();
    }
}

/// A download that did not end, and on Windows the previous program file of
/// the last update. The previous program can still run for some seconds.
fn remove_leftovers(program_file: PathBuf, cx: &App) {
    tokio_bridge::spawn_detached(cx, async move {
        let removal = tokio::task::spawn_blocking(move || remove_leftover_files(&program_file));
        match removal.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, "the files of an earlier update were not removed");
            }
            Err(_) => {
                tracing::error!(
                    "the removal of the files of an earlier update stopped with a panic"
                );
            }
        }
    });
}

/// The updater of the program, for the actions of the tray
pub struct GlobalUpdater(pub Entity<Updater>);

impl Global for GlobalUpdater {}

pub fn updater(cx: &App) -> Entity<Updater> {
    cx.global::<GlobalUpdater>().0.clone()
}

/// The command that starts the new version after the end of the program,
/// thus after the release of the lock of the single copy. Else the new
/// version gives its start to this copy, and ends.
#[derive(Clone, Default)]
pub struct Restart(Arc<Mutex<Option<ProgramCommand>>>);

impl Global for Restart {}

impl Restart {
    pub fn request(&self, command: ProgramCommand) {
        if let Ok(mut requested) = self.0.lock() {
            *requested = Some(command);
        }
    }

    pub fn take(&self) -> Option<ProgramCommand> {
        self.0
            .lock()
            .ok()
            .and_then(|mut requested| requested.take())
    }
}
