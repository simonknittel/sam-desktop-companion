// A release build on Windows opens no console window next to the program
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The autostart, the URL scheme and the notifications exist only for these
// systems
#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("The SAM Desktop Companion supports only Windows and Linux.");

mod autostart;
mod command_line;
mod companion;
#[cfg(windows)]
mod fixed_width;
mod handover;
mod notification;
mod older_entries;
mod texts;
mod theme;
mod third_party_licenses;
mod tokio_bridge;
mod tray;
mod ui;
mod updater;
mod url_scheme;
mod window_request;

use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::Arc;
use std::time::Duration;

use companion_core::login::{Login, LoginDefinitions};
use companion_core::protocol::RuntimeVersion;
use companion_core::settings::{
    DiagnosticsLog, SamAddress, SamAddressError, SettingsFile, SettingsFolder, SingleCopyLock,
    SingleCopyLockError, start_diagnostics_log,
};
use companion_core::update::{DOWNLOAD_PAGE_URL, ReleaseVersion, UpdateClient};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Global, QuitMode, WeakEntity, WindowBounds, WindowId,
    WindowOptions, px, size,
};

use crate::command_line::{Arguments, ProgramCommand, UPDATED_ARGUMENT};
use crate::companion::{Companion, GlobalCompanion, ProgramStart, SignInEnded, UpdateNecessary};
use crate::notification::Notification;
use crate::tokio_bridge::TokioRuntime;
use crate::tray::{InstallUpdate, OpenDownloadPage, OpenMainWindow, QuitProgram};
use crate::ui::{MainWindow, WINDOW_HEIGHT, WINDOW_MIN_HEIGHT, WINDOW_WIDTH};
use crate::updater::{CheckReason, GlobalUpdater, Restart, UpdateFound, UpdateInstalled, Updater};
use crate::url_scheme::UrlScheme;
use crate::window_request::WindowRequest;

pub const PROGRAM_NAME: &str = "SAM Desktop Companion";

/// The application id of the windows on Linux, for the grouping of the
/// desktop. Also the name of the desktop files and of the icon, thus the
/// desktop shows the name and the icon of the program for the windows.
pub const APP_ID: &str = "sam-desktop-companion";

/// The image of 256 pixels of `assets/windows/icon.ico`: the icon of the
/// notifications on Windows, and of the desktop file and the window on Linux
pub const ICON_PNG: &[u8] = include_bytes!("../assets/windows/notification-icon.png");

/// Why the program cannot start
enum StartProblem {
    NoAddress(SamAddressError),
    NoSettingsFolder,
    /// A different copy holds the lock of the settings folder
    AlreadyRunning {
        settings_folder: SettingsFolder,
        window_request: Option<WindowRequest>,
    },
    NotStarted,
}

impl StartProblem {
    fn text(&self) -> String {
        match self {
            Self::NoAddress(SamAddressError::NotConfigured) => {
                "Diese Version kennt keine Adresse von SAM. Setze die Umgebungsvariable SAM_BASE_URL."
                    .to_owned()
            }
            Self::NoAddress(_) => {
                "Die Adresse von SAM ist ungültig. Prüfe die Umgebungsvariable SAM_BASE_URL."
                    .to_owned()
            }
            Self::NoSettingsFolder => {
                "Der Ordner für die Einstellungen konnte nicht angelegt werden.".to_owned()
            }
            Self::AlreadyRunning { .. } => format!(
                "Der {PROGRAM_NAME} läuft schon. Öffne ihn über sein Symbol im Infobereich der Taskleiste."
            ),
            Self::NotStarted => {
                format!(
                "Der {PROGRAM_NAME} konnte nicht gestartet werden. Starte deinen Computer neu und versuche es erneut."
            )
            }
        }
    }
}

/// Keep it while the program runs
struct PreparedProgram {
    start: ProgramStart,
    window_request: Option<WindowRequest>,
    tokio: TokioRuntime,
    lock: SingleCopyLock,
    diagnostics_log: Option<DiagnosticsLog>,
}

/// What the start asks of the window. None for a start with the operating
/// system: then the program can run in the background. Only the settings URL
/// selects a tab. Each other URL of the scheme (also a URL that a website
/// changed) acts like a start without a URL. The program does not write a
/// URL into the log.
fn window_request(arguments: &Arguments, url_scheme: &UrlScheme) -> Option<WindowRequest> {
    let is_settings_url = arguments
        .url
        .as_deref()
        .is_some_and(|argument| url_scheme.is_settings_url(argument));
    if is_settings_url {
        Some(WindowRequest::ShowSettings)
    } else if arguments.is_autostart {
        None
    } else {
        Some(WindowRequest::Show)
    }
}

fn prepare(arguments: &Arguments) -> Result<PreparedProgram, StartProblem> {
    // Before the lock: a second start gives its window request to the
    // running copy
    let url_scheme = UrlScheme::load().ok_or(StartProblem::NotStarted)?;
    let window_request = window_request(arguments, &url_scheme);
    let address = match &arguments.base_url {
        Some(base_url) => SamAddress::parse(base_url),
        None => SamAddress::from_environment(),
    }
    .map_err(StartProblem::NoAddress)?;
    let settings_folder =
        SettingsFolder::open(&address).map_err(|_| StartProblem::NoSettingsFolder)?;
    let lock = match settings_folder.lock_single_copy() {
        Ok(lock) => lock,
        Err(SingleCopyLockError::AlreadyRunning) => {
            return Err(StartProblem::AlreadyRunning {
                settings_folder,
                window_request,
            });
        }
        Err(SingleCopyLockError::NotUsable(_)) => return Err(StartProblem::NotStarted),
    };

    let diagnostics_log = match start_diagnostics_log(&settings_folder) {
        Ok(log) => Some(log),
        Err(error) => {
            eprintln!("The diagnostics log is not available: {error}");
            None
        }
    };
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        is_autostart = arguments.is_autostart,
        is_updated = arguments.is_updated,
        ?window_request,
        "the program started"
    );

    let settings_file = SettingsFile::new(&settings_folder);
    let loaded = settings_file.load();
    if let Some(problem) = &loaded.problem {
        tracing::warn!(%problem, "the settings file had a problem");
    }
    let runtime_version =
        RuntimeVersion::parse(env!("CARGO_PKG_VERSION")).map_err(|_| StartProblem::NotStarted)?;
    let login_definitions = LoginDefinitions::load().map_err(|error| {
        tracing::error!(%error, "the login definitions are not valid");
        StartProblem::NotStarted
    })?;
    let tokio = TokioRuntime::start().map_err(|_| StartProblem::NotStarted)?;
    // Before the window opens, because the window and the run in the
    // background depend on the sign-in. A locked credential store can first
    // ask the owner for a password.
    let login = tokio
        .handle()
        .block_on(Login::open(address.clone(), login_definitions));

    Ok(PreparedProgram {
        start: ProgramStart {
            address,
            login,
            settings_folder,
            settings_file,
            settings: loaded.settings,
            runtime_version,
            url_scheme,
        },
        window_request,
        tokio,
        lock,
        diagnostics_log,
    })
}

struct MainWindowHandles {
    handle: AnyWindowHandle,
    view: WeakEntity<MainWindow>,
}

/// The main window, while it is open
struct MainWindowState(Option<MainWindowHandles>);

impl Global for MainWindowState {}

/// None while the main window is closed
fn main_window_handle(cx: &App) -> Option<AnyWindowHandle> {
    cx.global::<MainWindowState>()
        .0
        .as_ref()
        .map(|handles| handles.handle)
}

fn open_main_window(cx: &mut App) {
    show_main_window(WindowRequest::Show, cx);
}

/// False while the window is closed, minimized or behind a different program
fn is_main_window_active(cx: &mut App) -> bool {
    main_window_handle(cx).is_some_and(|handle| {
        handle
            .update(cx, |_, window, _| window.is_window_active())
            .unwrap_or(false)
    })
}

fn show_main_window(request: WindowRequest, cx: &mut App) {
    if let Some(handle) = main_window_handle(cx) {
        let is_open = handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok();
        if is_open {
            cx.activate(true);
            apply_window_request(request, cx);
            return;
        }
    }

    let window_bounds = companion::companion(cx)
        .read(cx)
        .main_window_placement()
        .and_then(|placement| ui::restored_window_bounds(placement, cx))
        .unwrap_or_else(|| WindowBounds::centered(size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx));
    let options = WindowOptions {
        window_bounds: Some(window_bounds),
        titlebar: Some(ui::titlebar_options()),
        app_id: Some(APP_ID.to_owned()),
        // The window cannot become narrower. On Windows, `fixed_width` also
        // keeps it from becoming wider. On Linux, GPUI gives the compositor
        // no maximum size, thus there the window can become wider.
        window_min_size: Some(size(px(WINDOW_WIDTH), px(WINDOW_MIN_HEIGHT))),
        // On Windows, the window has the icon resource of the program file
        #[cfg(target_os = "linux")]
        icon: window_icon(),
        ..Default::default()
    };
    let companion = companion::companion(cx);
    let updater = updater::updater(cx);
    match gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| MainWindow::new(companion, updater, window, cx))
    }) {
        Ok((handle, view)) => {
            #[cfg(windows)]
            fixed_width::keep_width(handle, cx);
            cx.set_global(MainWindowState(Some(MainWindowHandles {
                handle,
                view: view.downgrade(),
            })));
            cx.activate(true);
            apply_window_request(request, cx);
        }
        Err(error) => tracing::error!(%error, "the main window did not open"),
    }
}

/// Only X11 uses it. Wayland shows the icon of the desktop file of `APP_ID`
/// (see `url_scheme`).
#[cfg(target_os = "linux")]
fn window_icon() -> Option<Arc<image::RgbaImage>> {
    match image::load_from_memory_with_format(ICON_PNG, image::ImageFormat::Png) {
        Ok(icon) => Some(Arc::new(icon.into_rgba8())),
        Err(error) => {
            tracing::warn!(%error, "the icon of the window is not valid");
            None
        }
    }
}

/// Each time the window opens or shows again. The owner can have changed
/// the tray while the window was not shown.
fn apply_window_request(request: WindowRequest, cx: &mut App) {
    let view = cx
        .global::<MainWindowState>()
        .0
        .as_ref()
        .and_then(|handles| handles.view.upgrade());
    if let Some(view) = view {
        view.update(cx, |view, cx| match request {
            WindowRequest::Show => view.check_shown_tab(cx),
            WindowRequest::ShowSettings => view.show_settings(cx),
        });
    }
}

/// Closing the window keeps the program in the tray while the option is on
/// and the onboarding is done. Without a tray, the owner cannot open the
/// window again, thus the program quits.
fn handle_closed_window(window_id: WindowId, cx: &mut App) {
    if main_window_handle(cx).map(|handle| handle.window_id()) != Some(window_id) {
        return;
    }
    cx.set_global(MainWindowState(None));
    updater::updater(cx).update(cx, |updater, cx| updater.hide_updated_note(cx));
    companion::companion(cx).update(cx, |companion, _| companion.save_window_placement());
    if can_run_in_tray(cx) {
        run_in_tray(Duration::ZERO, quit_program, cx);
    } else {
        quit_program(cx);
    }
}

/// The option is on and the onboarding is done
fn can_run_in_tray(cx: &App) -> bool {
    let companion = companion::companion(cx).read(cx);
    companion.keeps_running_in_tray() && companion.is_set_up()
}

/// Keeps the program in the tray when the desktop shows the tray icon after
/// `wait`, else calls `without_tray`
fn run_in_tray(wait: Duration, without_tray: fn(&mut App), cx: &mut App) {
    let has_host = tray::check_host(wait, cx);
    cx.spawn(async move |cx| {
        if has_host.await {
            cx.update(notify_background_run);
        } else {
            cx.update(without_tray);
        }
    })
    .detach();
}

fn notify_background_run(cx: &mut App) {
    companion::companion(cx).update(cx, |companion, cx| companion.notify_background_run(cx));
}

fn quit_program(cx: &mut App) {
    companion::companion(cx).update(cx, |companion, cx| companion.quit_program(cx));
}

/// The window shows the installation and its errors
fn install_update(cx: &mut App) {
    open_main_window(cx);
    updater::updater(cx).update(cx, |updater, cx| updater.install(cx));
}

fn register_actions(cx: &mut App) {
    cx.on_action(|_: &OpenMainWindow, cx| open_main_window(cx));
    cx.on_action(|_: &InstallUpdate, cx| install_update(cx));
    cx.on_action(|_: &OpenDownloadPage, cx| cx.open_url(DOWNLOAD_PAGE_URL));
    cx.on_action(|_: &QuitProgram, cx| quit_program(cx));
}

/// None when the program does not look for updates
fn create_update_client() -> Option<UpdateClient> {
    match UpdateClient::for_this_program() {
        Ok(Some(client)) => Some(client),
        Ok(None) => {
            tracing::info!("this program does not look for updates");
            None
        }
        Err(error) => {
            tracing::error!(%error, "this program cannot look for updates");
            None
        }
    }
}

/// While the program runs only in the tray, a notification tells the new
/// version
fn notify_found_update(version: ReleaseVersion, cx: &mut App) {
    // The notification of the necessary update tells it already
    let is_necessary = companion::companion(cx).read(cx).is_update_necessary();
    if !is_necessary && main_window_handle(cx).is_none() && tray::has_host(cx) {
        companion::companion(cx).update(cx, |companion, cx| {
            companion.notify_update_available(version, cx);
        });
    }
}

/// The new copy gets the SAM address of this copy and no `--autostart`, thus
/// it opens its window and tells the new version
fn restart_after_update(address: &SamAddress, program_file: PathBuf, cx: &mut App) {
    let command = ProgramCommand::new(address, program_file).with_argument(UPDATED_ARGUMENT);
    cx.global::<Restart>().request(command);
    quit_program(cx);
}

fn start_updater(address: SamAddress, is_updated: bool, cx: &mut App) {
    let updater = cx.new(|cx| {
        Updater::new(
            create_update_client(),
            command_line::replaceable_program_path(),
            is_updated,
            cx,
        )
    });
    cx.set_global(GlobalUpdater(updater.clone()));
    cx.subscribe(&updater, |_, event: &UpdateFound, cx| {
        notify_found_update(event.0, cx);
    })
    .detach();
    cx.subscribe(&updater, move |_, event: &UpdateInstalled, cx| {
        restart_after_update(&address, event.program_file.clone(), cx);
    })
    .detach();
}

/// The running copy opens its window for a second start
fn start_handover(settings_folder: &Path, cx: &mut App) {
    let (requests, mut received) = tokio::sync::mpsc::unbounded_channel();
    let listening = {
        // The socket and the named pipe of tokio need the runtime of tokio
        // when they are made
        let _runtime_context = tokio_bridge::handle(cx).enter();
        handover::listen(settings_folder, requests)
    };
    match listening {
        Ok(accept_loop) => tokio_bridge::spawn_detached(cx, accept_loop),
        Err(error) => {
            tracing::warn!(%error, "the hand-over of a second start is not available");
            return;
        }
    }
    cx.spawn(async move |cx| {
        while let Some(request) = received.recv().await {
            cx.update(|cx| show_main_window(request, cx));
        }
    })
    .detach();
}

/// Again at each start: a portable program can move
fn register_url_scheme(url_scheme: UrlScheme, address: SamAddress, cx: &mut App) {
    let registration = cx.background_spawn(async move { url_scheme.register(&address) });
    cx.spawn(async move |_| {
        if let Err(error) = registration.await {
            tracing::warn!(%error, "the URL scheme was not registered");
        }
    })
    .detach();
}

/// `window_request`: None for a start with the operating system without the
/// settings URL
fn run_program(
    program: ProgramStart,
    tokio: tokio::runtime::Handle,
    window_request: Option<WindowRequest>,
    is_updated: bool,
    cx: &mut App,
) {
    tokio_bridge::init(tokio, cx);
    start_handover(program.settings_folder.path(), cx);
    register_url_scheme(program.url_scheme.clone(), program.address.clone(), cx);
    start_updater(program.address.clone(), is_updated, cx);
    let companion = cx.new(|cx| Companion::new(program, cx));
    cx.set_global(GlobalCompanion(companion.clone()));
    register_actions(cx);

    tray::create(cx);
    cx.set_global(MainWindowState(None));
    cx.observe(&companion, |_, cx| tray::update(cx)).detach();
    cx.observe(&updater::updater(cx), |_, cx| tray::update(cx))
        .detach();
    cx.subscribe(&companion, |companion, _: &UpdateNecessary, cx| {
        updater::updater(cx).update(cx, |updater, cx| {
            updater.check(CheckReason::Background, cx);
        });
        // The active window shows the note. Behind the game, nobody sees it.
        if !is_main_window_active(cx) {
            companion.update(cx, |companion, cx| {
                companion.notify(Notification::UpdateNecessary, cx);
            });
        }
    })
    .detach();
    cx.subscribe(&companion, |companion, _: &SignInEnded, cx| {
        // With an open window, the onboarding shows the sign-in
        if main_window_handle(cx).is_none() {
            companion.update(cx, |companion, cx| {
                companion.notify(Notification::SignInEnded, cx);
            });
        }
    })
    .detach();
    cx.on_window_closed(|cx, window_id| handle_closed_window(window_id, cx))
        .detach();
    // A quit that the program did not start, for example at the end of the
    // session of the operating system. GPUI waits only a short time.
    cx.on_app_quit(|cx| {
        let handle = companion::companion(cx).update(cx, |companion, _| {
            companion.save_window_placement();
            companion.take_runtime_handle()
        });
        async move {
            if let Some(handle) = handle {
                handle.quit().await;
            }
        }
    })
    .detach();

    // The start with the operating system while the run in the tray is on
    // opens no window, only after the onboarding. Else the window shows the
    // missing step.
    match window_request {
        Some(request) => show_main_window(request, cx),
        None if can_run_in_tray(cx) => {
            run_in_tray(tray::HOST_WAIT_AFTER_START, open_main_window, cx);
        }
        None => open_main_window(cx),
    }
}

/// Asks the running copy to show its window. False when it did not confirm.
fn hand_over(settings_folder: &SettingsFolder, request: WindowRequest) -> bool {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) => runtime
            .block_on(handover::request_open_window(
                settings_folder.path(),
                request,
            ))
            .is_ok(),
        Err(_) => false,
    }
}

fn application(quit_mode: QuitMode) -> gpui_kit::Application {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(quit_mode)
}

/// The program ends when the owner closes the message
fn show_start_problem(text: String) {
    application(QuitMode::LastWindowClosed).run(move |cx| {
        gpui_kit::init(cx);
        theme::apply(cx);
        ui::open_message_window("Start nicht möglich", &text, cx);
    });
}

fn main() {
    let arguments = Arguments::parse(std::env::args_os());
    match prepare(&arguments) {
        Ok(PreparedProgram {
            start,
            window_request,
            tokio,
            lock,
            diagnostics_log,
        }) => {
            let tokio_handle = tokio.handle();
            let restart = Restart::default();
            let requested_restart = restart.clone();
            let is_updated = arguments.is_updated;
            application(QuitMode::Explicit).run(move |cx| {
                gpui_kit::init(cx);
                theme::apply(cx);
                cx.set_global(requested_restart);
                run_program(start, tokio_handle, window_request, is_updated, cx);
            });
            tracing::info!("the program ended");
            // Also ends the endpoint of the hand-over
            tokio.shut_down();
            // The lock and the log stay until the end. The new version after
            // an update starts only after the release of the lock: else it
            // gives its start to this copy, and ends.
            drop(lock);
            if let Some(command) = restart.take() {
                match command.spawn() {
                    Ok(()) => tracing::info!("the new version started"),
                    Err(error) => tracing::error!(%error, "the new version did not start"),
                }
            }
            drop(diagnostics_log);
        }
        Err(problem) => {
            let text = problem.text();
            if let StartProblem::AlreadyRunning {
                settings_folder,
                window_request,
            } = problem
            {
                // A start with the operating system while the program runs
                // already ends without a message
                let Some(request) = window_request else {
                    return;
                };
                if hand_over(&settings_folder, request) {
                    return;
                }
            }
            show_start_problem(text);
        }
    }
}
