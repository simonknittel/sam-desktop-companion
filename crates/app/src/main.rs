// A release build on Windows opens no console window next to the program
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod arguments;
mod autostart;
mod companion;
mod older_entries;
mod texts;
mod theme;
mod tokio_bridge;
mod tray;
mod ui;

use companion_core::protocol::RuntimeVersion;
use companion_core::settings::{
    DiagnosticsLog, SamAddress, SamAddressError, SettingsFile, SettingsFolder, SingleCopyLock,
    SingleCopyLockError, start_diagnostics_log,
};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Global, QuitMode, TitlebarOptions, WindowBounds,
    WindowId, WindowOptions, px, size,
};

use crate::arguments::Arguments;
use crate::companion::{Companion, GlobalCompanion, ProgramStart};
use crate::tokio_bridge::TokioRuntime;
use crate::tray::{OpenMainWindow, QuitProgram, ToggleRuntime};
use crate::ui::{MainWindow, WINDOW_HEIGHT, WINDOW_WIDTH};

pub const PROGRAM_NAME: &str = "SAM Desktop Companion";

/// The application id of the windows on Linux, for the grouping of the
/// desktop
pub const APP_ID: &str = "sam-desktop-companion";

/// Why the program cannot start
enum StartProblem {
    NoAddress(SamAddressError),
    NoSettingsFolder,
    AlreadyRunning,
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
            Self::AlreadyRunning => format!(
                "Der {PROGRAM_NAME} läuft schon. Öffne ihn über sein Symbol im Infobereich der Taskleiste."
            ),
            Self::NotStarted => {
                "Das Programm konnte nicht gestartet werden. Starte deinen Computer neu und versuche es erneut."
                    .to_owned()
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

fn prepare(arguments: &Arguments) -> Result<PreparedProgram, StartProblem> {
    let address = match &arguments.base_url {
        Some(base_url) => SamAddress::parse(base_url),
        None => SamAddress::from_environment(),
    }
    .map_err(StartProblem::NoAddress)?;
    let settings_folder =
        SettingsFolder::open(&address).map_err(|_| StartProblem::NoSettingsFolder)?;
    let lock = settings_folder
        .lock_single_copy()
        .map_err(|error| match error {
            SingleCopyLockError::AlreadyRunning => StartProblem::AlreadyRunning,
            SingleCopyLockError::NotUsable(_) => StartProblem::NotStarted,
        })?;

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

    let settings_file = SettingsFile::new(&settings_folder);
    let loaded = settings_file.load();
    if let Some(problem) = &loaded.problem {
        tracing::warn!(%problem, "the settings file had a problem");
    }
    let runtime_version =
        RuntimeVersion::parse(env!("CARGO_PKG_VERSION")).map_err(|_| StartProblem::NotStarted)?;
    let tokio = TokioRuntime::start().map_err(|_| StartProblem::NotStarted)?;

    Ok(PreparedProgram {
        start: ProgramStart {
            address,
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
    has_tray: bool,
}

impl Global for MainWindowState {}

fn open_main_window(cx: &mut App) {
    let state = cx.global::<MainWindowState>();
    let has_tray = state.has_tray;
    if let Some(handle) = state.handle {
        let is_open = handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok();
        if is_open {
            cx.activate(true);
            return;
        }
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(
            size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
            cx,
        )),
        titlebar: Some(TitlebarOptions {
            title: Some(PROGRAM_NAME.into()),
            ..Default::default()
        }),
        app_id: Some(APP_ID.to_owned()),
        window_min_size: Some(size(px(480.), px(360.))),
        ..Default::default()
    };
    let companion = companion::companion(cx);
    match gpui_kit::open_window(options, cx, |window, cx| {
        cx.new(|cx| MainWindow::new(companion, has_tray, window, cx))
    }) {
        Ok((handle, _)) => {
            cx.global_mut::<MainWindowState>().handle = Some(handle);
            cx.activate(true);
        }
        Err(error) => tracing::error!(%error, "the main window did not open"),
    }
}

/// Closing the window keeps the program in the tray. Without a tray, the
/// owner cannot open the window again, thus the program quits.
fn handle_closed_window(window_id: WindowId, cx: &mut App) {
    let state = cx.global_mut::<MainWindowState>();
    if state.handle.map(|handle| handle.window_id()) != Some(window_id) {
        return;
    }
    state.handle = None;
    if !state.has_tray {
        quit_program(cx);
        return;
    }

    let has_tray_host = cx.background_spawn(async { tray::has_tray_host() });
    cx.spawn(async move |cx| {
        if !has_tray_host.await {
            cx.update(quit_program);
        }
    })
    .detach();
}

fn quit_program(cx: &mut App) {
    companion::companion(cx).update(cx, |companion, cx| companion.quit_program(cx));
}

fn register_actions(cx: &mut App) {
    cx.on_action(|_: &OpenMainWindow, cx| open_main_window(cx));
    cx.on_action(|_: &ToggleRuntime, cx| {
        companion::companion(cx).update(cx, |companion, cx| companion.toggle_runtime(cx));
    });
    cx.on_action(|_: &QuitProgram, cx| quit_program(cx));
}

fn run_program(
    program: ProgramStart,
    tokio: tokio::runtime::Handle,
    is_autostart: bool,
    cx: &mut App,
) {
    tokio_bridge::init(tokio, cx);
    let companion = cx.new(|cx| Companion::new(program, cx));
    cx.set_global(GlobalCompanion(companion.clone()));
    register_actions(cx);

    let has_tray = tray::create(cx);
    cx.set_global(MainWindowState {
        handle: None,
        has_tray,
    });
    cx.observe(&companion, |_, cx| tray::update(cx)).detach();
    cx.on_window_closed(|cx, window_id| handle_closed_window(window_id, cx))
        .detach();
    // A quit that the program did not start, for example at the end of the
    // session of the operating system. GPUI waits only a short time.
    cx.on_app_quit(|cx| {
        let handle =
            companion::companion(cx).update(cx, |companion, _| companion.take_runtime_handle());
        async move {
            if let Some(handle) = handle {
                handle.quit().await;
            }
        }
    })
    .detach();

    if !is_autostart || !has_tray {
        open_main_window(cx);
    } else {
        open_main_window_without_tray_host(cx);
    }
}

/// The start with the operating system opens no window. A Linux desktop
/// without a host of the tray then shows nothing, thus the window opens. The
/// panel of the desktop can start after the program.
#[cfg(target_os = "linux")]
fn open_main_window_without_tray_host(cx: &mut App) {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(tray::TRAY_HOST_WAIT).await;
        let has_tray_host = cx.background_spawn(async { tray::has_tray_host() }).await;
        if !has_tray_host {
            cx.update(open_main_window);
        }
    })
    .detach();
}

#[cfg(not(target_os = "linux"))]
fn open_main_window_without_tray_host(_cx: &mut App) {}

fn main() {
    let arguments = Arguments::parse(std::env::args_os());
    let prepared = prepare(&arguments);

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
            let is_autostart = arguments.is_autostart;
            application.run(move |cx| {
                gpui_kit::init(cx);
                theme::apply(cx);
                run_program(start, tokio_handle, is_autostart, cx);
            });
            tracing::info!("the program ended");
            tokio.shut_down();
            // The lock and the log stay until the end
            drop(lock);
            drop(diagnostics_log);
        }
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
