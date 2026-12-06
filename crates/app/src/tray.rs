//! The tray icon with its menu. A click on the icon opens the main window.

use companion_core::update::ReleaseVersion;
use gpui_kit::{App, Global, Image, ImageFormat, MenuItem, actions};
use gpui_tray::{Icon, Tray};

use crate::companion;
use crate::texts::{download_menu_item_text, tray_tooltip, update_menu_item_text};
use crate::updater::{self, Installation};

actions!(
    sam_desktop_companion,
    [
        /// Opens the main window, or brings it to the front
        OpenMainWindow,
        /// Opens the main window and installs the offered update
        InstallUpdate,
        /// Opens the download page, when the program cannot install the
        /// offered update
        OpenDownloadPage,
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

/// The version of the menu item of the update. None while no update is
/// offered, and during the installation.
fn offered_version(cx: &App) -> Option<ReleaseVersion> {
    let updater = updater::updater(cx).read(cx);
    if updater.installation() == Installation::Running {
        return None;
    }
    updater.offer().map(|offer| offer.version)
}

struct GlobalTray {
    tray: Tray,
    /// The program changes the tray only when the tooltip or the menu
    /// changed: the runtime gives a new snapshot at each new line of the
    /// game.
    tooltip: String,
    offered_version: Option<ReleaseVersion>,
}

impl Global for GlobalTray {}

/// False when the operating system has no tray, for example a Linux session
/// without a session bus
pub fn create(cx: &mut App) -> bool {
    let tooltip = current_tooltip(cx);
    let offered_version = offered_version(cx);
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
            cx.set_global(GlobalTray {
                tray,
                tooltip,
                offered_version,
            });
            true
        }
        Err(error) => {
            tracing::warn!(%error, "the tray icon is not available");
            false
        }
    }
}

fn build_menu(cx: &mut App) -> Vec<MenuItem> {
    let mut items = vec![MenuItem::action("Öffnen", OpenMainWindow)];
    if let Some(version) = offered_version(cx) {
        items.push(if updater::updater(cx).read(cx).can_install() {
            MenuItem::action(update_menu_item_text(version), InstallUpdate)
        } else {
            MenuItem::action(download_menu_item_text(version), OpenDownloadPage)
        });
    }
    items.push(MenuItem::separator());
    items.push(MenuItem::action("Beenden", QuitProgram));
    items
}

/// After each change of the state of the program
pub fn update(cx: &mut App) {
    let Some(current) = cx.try_global::<GlobalTray>() else {
        return;
    };
    let tray = current.tray.clone();
    let tooltip = current_tooltip(cx);
    if tooltip != current.tooltip {
        if let Err(error) = tray.set_tooltip(Some(tooltip.clone()), cx) {
            tracing::warn!(%error, "the tray icon did not change");
        }
        cx.global_mut::<GlobalTray>().tooltip = tooltip;
    }

    let offered_version = offered_version(cx);
    if offered_version != cx.global::<GlobalTray>().offered_version {
        if let Err(error) = tray.refresh_menu(cx) {
            tracing::warn!(%error, "the menu of the tray icon did not change");
        }
        cx.global_mut::<GlobalTray>().offered_version = offered_version;
    }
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
