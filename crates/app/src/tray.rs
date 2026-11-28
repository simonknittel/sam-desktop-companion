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
        /// Quits the runtime and the program
        QuitProgram
    ]
);

/// The icon of SAM
const ICON_SVG: &[u8] = include_bytes!("../assets/icon.svg");

/// The panel of a Linux desktop can start after the program
#[cfg(target_os = "linux")]
pub const TRAY_HOST_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn current_tooltip(cx: &App) -> String {
    tray_tooltip(companion::companion(cx).read(cx).connection_state())
}

struct GlobalTray {
    tray: Tray,
    /// The program changes the tray only when the tooltip changed: the
    /// runtime gives a new snapshot at each new line of the game.
    tooltip: String,
}

impl Global for GlobalTray {}

/// False when the operating system has no tray, for example a Linux session
/// without a session bus
pub fn create(cx: &mut App) -> bool {
    let tooltip = current_tooltip(cx);
    let image = Image::from_bytes(ImageFormat::Svg, ICON_SVG.to_vec());
    let tray = Icon::from_gpui(&image, cx).build().and_then(|icon| {
        Tray::builder()
            .icon(icon)
            .title(crate::PROGRAM_NAME)
            .tooltip(tooltip.clone())
            .on_activate(OpenMainWindow)
            .menu(build_menu)
            .build(cx)
    });
    match tray {
        Ok(tray) => {
            cx.set_global(GlobalTray { tray, tooltip });
            true
        }
        Err(error) => {
            tracing::warn!(%error, "the tray icon is not available");
            false
        }
    }
}

fn build_menu(_cx: &mut App) -> Vec<MenuItem> {
    vec![
        MenuItem::action("Öffnen", OpenMainWindow),
        MenuItem::separator(),
        MenuItem::action("Beenden", QuitProgram),
    ]
}

/// After each change of the state of the program
pub fn update(cx: &mut App) {
    let Some(current) = cx.try_global::<GlobalTray>() else {
        return;
    };
    let tooltip = current_tooltip(cx);
    if tooltip == current.tooltip {
        return;
    }
    let tray = current.tray.clone();
    if let Err(error) = tray.set_tooltip(Some(tooltip.clone()), cx) {
        tracing::warn!(%error, "the tray icon did not change");
    }
    cx.global_mut::<GlobalTray>().tooltip = tooltip;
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
