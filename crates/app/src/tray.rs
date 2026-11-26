//! The tray icon with its menu. A click on the icon opens the main window.

use gpui_kit::{App, Global, Image, ImageFormat, MenuItem, actions};
use gpui_tray::{Icon, Tray};

use crate::companion;
use crate::texts::tray_tooltip;

actions!(
    sam_desktop_companion,
    [
        /// Opens the main window, or brings it to the front
        OpenMainWindow,
        /// Starts or stops the runtime
        ToggleRuntime,
        /// Quits the runtime and the program
        QuitProgram
    ]
);

/// The icon of SAM
const ICON_SVG: &[u8] = include_bytes!("../assets/icon.svg");

/// The panel of a Linux desktop can start after the program
#[cfg(target_os = "linux")]
pub const TRAY_HOST_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What the tray shows. The program changes the tray only when it changed:
/// the runtime gives a new snapshot at each new line of the game.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TrayState {
    tooltip: String,
    is_running: bool,
    can_toggle: bool,
}

impl TrayState {
    fn current(cx: &App) -> Self {
        let companion = companion::companion(cx).read(cx);
        let is_running = companion.is_runtime_running();
        Self {
            tooltip: tray_tooltip(companion.snapshot(), companion.is_signed_in()),
            is_running,
            can_toggle: is_running || companion.can_start(),
        }
    }
}

struct GlobalTray {
    tray: Tray,
    state: TrayState,
}

impl Global for GlobalTray {}

/// False when the operating system has no tray, for example a Linux session
/// without a session bus
pub fn create(cx: &mut App) -> bool {
    let state = TrayState::current(cx);
    let image = Image::from_bytes(ImageFormat::Svg, ICON_SVG.to_vec());
    let tray = Icon::from_gpui(&image, cx).build().and_then(|icon| {
        Tray::builder()
            .icon(icon)
            .title(crate::PROGRAM_NAME)
            .tooltip(state.tooltip.clone())
            .on_activate(OpenMainWindow)
            .menu(build_menu)
            .build(cx)
    });
    match tray {
        Ok(tray) => {
            cx.set_global(GlobalTray { tray, state });
            true
        }
        Err(error) => {
            tracing::warn!(%error, "the tray icon is not available");
            false
        }
    }
}

fn build_menu(cx: &mut App) -> Vec<MenuItem> {
    let state = TrayState::current(cx);
    let toggle_label = if state.is_running {
        "Stoppen"
    } else {
        "Starten"
    };

    vec![
        MenuItem::action("Öffnen", OpenMainWindow),
        MenuItem::action(toggle_label, ToggleRuntime).disabled(!state.can_toggle),
        MenuItem::separator(),
        MenuItem::action("Beenden", QuitProgram),
    ]
}

/// After each change of the state of the program
pub fn update(cx: &mut App) {
    let Some(current) = cx.try_global::<GlobalTray>() else {
        return;
    };
    let state = TrayState::current(cx);
    if state == current.state {
        return;
    }
    let tray = current.tray.clone();
    let is_menu_changed = (state.is_running, state.can_toggle)
        != (current.state.is_running, current.state.can_toggle);

    let mut result = tray.set_tooltip(Some(state.tooltip.clone()), cx);
    if is_menu_changed {
        result = result.and_then(|()| tray.refresh_menu(cx));
    }
    if let Err(error) = result {
        tracing::warn!(%error, "the tray icon did not change");
    }
    cx.global_mut::<GlobalTray>().state = state;
}

/// A Linux desktop shows the tray only with a host of the StatusNotifierItem
/// protocol, for example GNOME without an extension does not show it
#[cfg(target_os = "linux")]
pub fn has_tray_host() -> bool {
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";

    zbus::block_on(async {
        let connection = zbus::Connection::session().await.ok()?;
        let proxy = zbus::fdo::DBusProxy::new(&connection).await.ok()?;
        let name = zbus::names::BusName::try_from(WATCHER).ok()?;
        proxy.name_has_owner(name).await.ok()
    })
    .unwrap_or(false)
}

#[cfg(not(target_os = "linux"))]
pub fn has_tray_host() -> bool {
    true
}
