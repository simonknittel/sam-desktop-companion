// A release build on Windows opens no console window next to the program
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod arguments;
mod autostart;
mod background_notification;
mod command_line;
mod companion;
#[cfg(windows)]
mod fixed_width;
mod handover;
mod older_entries;
mod texts;
mod theme;
mod tokio_bridge;
mod tray;
mod ui;
mod url_scheme;
mod window_request;

use std::path::Path;

use companion_core::login::LoginDefinitions;
use companion_core::protocol::{RuntimeVersion, SharedDefinitions};
use companion_core::settings::{
    DiagnosticsLog, SamAddress, SamAddressError, SettingsFile, SettingsFolder, SingleCopyLock,
    SingleCopyLockError, start_diagnostics_log,
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Global, QuitMode, WeakEntity, WindowBounds, WindowId,
    WindowOptions, px, size,
};

use crate::arguments::Arguments;
use crate::companion::{Companion, GlobalCompanion, ProgramStart};
use crate::tokio_bridge::TokioRuntime;
use crate::tray::{OpenMainWindow, QuitProgram};
use crate::ui::{MainWindow, WINDOW_HEIGHT, WINDOW_MIN_HEIGHT, WINDOW_WIDTH};
use crate::url_scheme::OpenUrl;
use crate::window_request::WindowRequest;

pub const PROGRAM_NAME: &str = "SAM Desktop Companion";

/// The application id of the windows on Linux, for the grouping of the
/// desktop
pub const APP_ID: &str = "sam-desktop-companion";

/// Why the program cannot start
enum StartProblem {
    NoAddress(SamAddressError),
    NoSettingsFolder,
    /// A different copy holds the lock of the settings folder
    AlreadyRunning(SettingsFolder),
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
            Self::AlreadyRunning(_) => format!(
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
    tokio: TokioRuntime,
    lock: SingleCopyLock,
    diagnostics_log: Option<DiagnosticsLog>,
}

/// The URL that the operating system gave the program
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UrlArgument {
    None,
    /// The open URL or the settings URL: the window opens, nothing else
    /// happens
    Window(WindowRequest),
    /// A different URL or text, for example of a website that changed the
    /// link. The program does not write it into the log.
    Ignored,
}

impl UrlArgument {
    fn new(argument: Option<&str>, open_url: Option<&OpenUrl>) -> Self {
        match (argument, open_url) {
            (None, _) => Self::None,
            (Some(argument), Some(open_url)) => {
                open_url.parse(argument).map_or(Self::Ignored, Self::Window)
            }
            (Some(_), None) => Self::Ignored,
        }
    }
}

fn prepare(arguments: &Arguments, url: UrlArgument) -> Result<PreparedProgram, StartProblem> {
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
            return Err(StartProblem::AlreadyRunning(settings_folder));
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
        "the program started"
    );
    match url {
        UrlArgument::None => {}
        UrlArgument::Window(request) => {
            tracing::info!(?request, "a URL of the scheme started the program");
        }
        UrlArgument::Ignored => {
            tracing::info!("the program ignored an argument that is not a URL of the scheme");
        }
    }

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

    Ok(PreparedProgram {
        start: ProgramStart {
            address,
            login_definitions,
            settings_folder,
            settings_file,
            settings: loaded.settings,
            runtime_version,
        },
        tokio,
        lock,
        diagnostics_log,
    })
}

/// The main window, while it is open
struct MainWindowState {
    handle: Option<AnyWindowHandle>,
    view: Option<WeakEntity<MainWindow>>,
    has_tray: bool,
    /// The notification of the first run in the background opens it
    settings_url: Option<String>,
}

impl Global for MainWindowState {}

fn open_main_window(cx: &mut App) {
    show_main_window(WindowRequest::Show, cx);
}

fn show_main_window(request: WindowRequest, cx: &mut App) {
    let state = cx.global::<MainWindowState>();
    let has_tray = state.has_tray;
    if let Some(handle) = state.handle {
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
        ..Default::default()
    };
    let companion = companion::companion(cx);
    match gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| MainWindow::new(companion, has_tray, window, cx))
    }) {
        Ok((handle, view)) => {
            #[cfg(windows)]
            fixed_width::keep_width(handle, cx);
            let state = cx.global_mut::<MainWindowState>();
            state.handle = Some(handle);
            state.view = Some(view.downgrade());
            cx.activate(true);
            apply_window_request(request, cx);
        }
        Err(error) => tracing::error!(%error, "the main window did not open"),
    }
}

fn apply_window_request(request: WindowRequest, cx: &mut App) {
    match request {
        WindowRequest::Show => {}
        WindowRequest::ShowSettings => {
            let view = cx
                .global::<MainWindowState>()
                .view
                .as_ref()
                .and_then(WeakEntity::upgrade);
            if let Some(view) = view {
                view.update(cx, |view, cx| view.show_settings(cx));
            }
        }
    }
}

/// Closing the window keeps the program in the tray while the option is on
/// and the onboarding is done. Without a tray, the owner cannot open the
/// window again, thus the program quits.
fn handle_closed_window(window_id: WindowId, cx: &mut App) {
    let state = cx.global_mut::<MainWindowState>();
    if state.handle.map(|handle| handle.window_id()) != Some(window_id) {
        return;
    }
    state.handle = None;
    state.view = None;
    let has_tray = state.has_tray;
    companion::companion(cx).update(cx, |companion, _| companion.save_window_placement());
    let companion = companion::companion(cx).read(cx);
    if !has_tray || !companion.keeps_running_in_tray() || !companion.is_set_up() {
        quit_program(cx);
        return;
    }

    let has_tray_host = cx.background_spawn(async { tray::has_tray_host() });
    cx.spawn(async move |cx| {
        if has_tray_host.await {
            cx.update(notify_background_run);
        } else {
            cx.update(quit_program);
        }
    })
    .detach();
}

fn notify_background_run(cx: &mut App) {
    let settings_url = cx.global::<MainWindowState>().settings_url.clone();
    companion::companion(cx).update(cx, |companion, cx| {
        companion.notify_background_run(settings_url, cx);
    });
}

fn quit_program(cx: &mut App) {
    companion::companion(cx).update(cx, |companion, cx| companion.quit_program(cx));
}

fn register_actions(cx: &mut App) {
    cx.on_action(|_: &OpenMainWindow, cx| open_main_window(cx));
    cx.on_action(|_: &QuitProgram, cx| quit_program(cx));
}

/// The running copy opens its window for a second start
fn start_handover(settings_folder: &Path, cx: &mut App) {
    let (requests, mut received) = tokio::sync::mpsc::unbounded_channel();
    let listening = {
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
fn register_url_scheme(open_url: OpenUrl, address: SamAddress, cx: &mut App) {
    let registration = cx.background_spawn(async move { open_url.register(&address) });
    cx.spawn(async move |_| {
        if let Err(error) = registration.await {
            tracing::warn!(%error, "the URL scheme was not registered");
        }
    })
    .detach();
}

/// `window_request`: None for a start with the operating system without a
/// URL of the scheme
fn run_program(
    program: ProgramStart,
    tokio: tokio::runtime::Handle,
    window_request: Option<WindowRequest>,
    open_url: Option<OpenUrl>,
    cx: &mut App,
) {
    tokio_bridge::init(tokio, cx);
    start_handover(program.settings_folder.path(), cx);
    let settings_url = open_url.as_ref().map(OpenUrl::settings_url);
    match open_url {
        Some(open_url) => register_url_scheme(open_url, program.address.clone(), cx),
        None => tracing::error!("the shared definitions have no valid open URL"),
    }
    let companion = cx.new(|cx| Companion::new(program, cx));
    cx.set_global(GlobalCompanion(companion.clone()));
    register_actions(cx);

    let has_tray = tray::create(cx);
    cx.set_global(MainWindowState {
        handle: None,
        view: None,
        has_tray,
        settings_url,
    });
    cx.observe(&companion, |_, cx| tray::update(cx)).detach();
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

    match window_request {
        Some(request) => show_main_window(request, cx),
        None if !has_tray => open_main_window(cx),
        None => run_in_background(cx),
    }
}

/// The start with the operating system opens no window, only after the
/// onboarding. Else the window shows the missing step.
fn run_in_background(cx: &mut App) {
    let login_known =
        companion::companion(cx).update(cx, |companion, _| companion.wait_for_login());
    cx.spawn(async move |cx| {
        let is_set_up = login_known.await.is_ok()
            && cx.update(|cx| companion::companion(cx).read(cx).is_set_up());
        if is_set_up && has_tray_host_after_start(cx).await {
            cx.update(notify_background_run);
        } else {
            cx.update(open_main_window);
        }
    })
    .detach();
}

/// A Linux desktop without a host of the tray shows nothing of the program.
/// The panel of the desktop can start after the program.
#[cfg(target_os = "linux")]
async fn has_tray_host_after_start(cx: &mut gpui_kit::AsyncApp) -> bool {
    cx.background_executor().timer(tray::TRAY_HOST_WAIT).await;
    cx.background_spawn(async { tray::has_tray_host() }).await
}

#[cfg(not(target_os = "linux"))]
async fn has_tray_host_after_start(_cx: &mut gpui_kit::AsyncApp) -> bool {
    true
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

fn main() {
    let arguments = Arguments::parse(std::env::args_os());
    let open_url = SharedDefinitions::load()
        .ok()
        .as_ref()
        .and_then(OpenUrl::new);
    let url = UrlArgument::new(arguments.url.as_deref(), open_url.as_ref());
    let window_request = match url {
        UrlArgument::Window(request) => Some(request),
        UrlArgument::None | UrlArgument::Ignored if !arguments.is_autostart => {
            Some(WindowRequest::Show)
        }
        UrlArgument::None | UrlArgument::Ignored => None,
    };
    let prepared = prepare(&arguments, url);

    let application = gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .with_quit_mode(QuitMode::Explicit);

    match prepared {
        Ok(PreparedProgram {
            start,
            tokio,
            lock,
            diagnostics_log,
        }) => {
            let tokio_handle = tokio.handle();
            application.run(move |cx| {
                gpui_kit::init(cx);
                theme::apply(cx);
                run_program(start, tokio_handle, window_request, open_url, cx);
            });
            tracing::info!("the program ended");
            tokio.shut_down();
            // The lock and the log stay until the end
            drop(lock);
            drop(diagnostics_log);
        }
        // A start with the operating system while the program runs already
        Err(StartProblem::AlreadyRunning(_)) if window_request.is_none() => {}
        Err(StartProblem::AlreadyRunning(settings_folder))
            if hand_over(
                &settings_folder,
                window_request.unwrap_or(WindowRequest::Show),
            ) => {}
        Err(problem) => {
            let text = problem.text();
            application.run(move |cx| {
                gpui_kit::init(cx);
                theme::apply(cx);
                cx.set_quit_mode(QuitMode::LastWindowClosed);
                ui::open_message_window("Start nicht möglich", &text, cx);
            });
        }
    }
}
