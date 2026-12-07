//! The tray icon with its menu. A click on the icon opens the main window.

use std::time::Duration;

use companion_core::update::ReleaseVersion;
use gpui_kit::{App, Global, Image, ImageFormat, MenuItem, Task, actions};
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

/// The wait of [`check_host`] after a start with the operating system: the
/// panel of a Linux desktop can start after the program
pub const HOST_WAIT_AFTER_START: Duration = Duration::from_secs(5);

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
    /// The result of the last [`check_host`]. True until a check finds no
    /// host.
    has_host: bool,
}

impl Global for GlobalTray {}

/// Without a tray of the operating system, for example in a Linux session
/// without a session bus, the program has no tray icon. The first
/// [`check_host`] starts at once.
pub fn create(cx: &mut App) {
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
                has_host: true,
            });
            check_host(Duration::ZERO, cx).detach();
        }
        Err(error) => tracing::warn!(%error, "the tray icon is not available"),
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

/// True while the desktop shows the tray icon: the icon exists, and the last
/// [`check_host`] found a host
pub fn has_host(cx: &App) -> bool {
    cx.try_global::<GlobalTray>()
        .is_some_and(|tray| tray.has_host)
}

/// Checks after `wait` if the desktop shows the tray icon, and keeps the
/// result for [`has_host`]. A Linux desktop shows it only with a host of the
/// StatusNotifierItem protocol, for example GNOME without an extension does
/// not show it.
#[cfg(target_os = "linux")]
pub fn check_host(wait: Duration, cx: &mut App) -> Task<bool> {
    use gpui_kit::AppContext as _;

    if !cx.has_global::<GlobalTray>() {
        return Task::ready(false);
    }
    cx.spawn(async move |cx| {
        if !wait.is_zero() {
            cx.background_executor().timer(wait).await;
        }
        let has_host = cx.background_spawn(async { has_watcher() }).await;
        cx.update(|cx| {
            let tray = cx.global_mut::<GlobalTray>();
            if tray.has_host != has_host {
                tray.has_host = has_host;
                // The tab "Einstellungen" shows the option of the tray only
                // with a host
                cx.refresh_windows();
            }
        });
        has_host
    })
}

/// Windows always shows the tray icon
#[cfg(windows)]
pub fn check_host(_wait: Duration, cx: &mut App) -> Task<bool> {
    Task::ready(cx.has_global::<GlobalTray>())
}

/// It blocks the thread
#[cfg(target_os = "linux")]
fn has_watcher() -> bool {
    const WATCHER: &str = "org.kde.StatusNotifierWatcher";

    zbus::block_on(async {
        let connection = zbus::Connection::session().await.ok()?;
        let proxy = zbus::fdo::DBusProxy::new(&connection).await.ok()?;
        let name = zbus::names::BusName::try_from(WATCHER).ok()?;
        proxy.name_has_owner(name).await.ok()
    })
    .unwrap_or(false)
}
