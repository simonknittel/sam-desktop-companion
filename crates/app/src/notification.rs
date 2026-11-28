//! The notifications of the operating system while the window is closed.
//!
//! - Windows: a toast through WinRT. A program without a package needs an
//!   AppUserModelID with a display name and an icon in the registry of the
//!   user (`HKCU\Software\Classes\AppUserModelId\<id>`). The program writes
//!   the icon into its settings folder. A click opens a URL of the URL
//!   scheme (protocol activation): Windows starts a second copy with the
//!   URL, and the hand-over gives the request to this copy.
//! - Linux: a desktop notification over D-Bus
//!   (`org.freedesktop.Notifications`). A click does nothing: the signal
//!   `ActionInvoked` needs a connection that waits until the owner closes
//!   the notification, also for hours.

use std::io;
use std::path::Path;

use companion_core::settings::SamAddress;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notification {
    /// The first run in the background: the window closed, or the program
    /// started with the operating system, each while the run in the tray is
    /// on. A click opens the tab "Einstellungen" (Windows).
    BackgroundRun,
    /// The sign-in ended while the window was closed. A click opens the
    /// window (Windows).
    SignInEnded,
}

impl Notification {
    fn title(self) -> &'static str {
        match self {
            Self::BackgroundRun => "SAM Desktop Companion läuft im Hintergrund.",
            Self::SignInEnded => "Du bist im SAM Desktop Companion abgemeldet.",
        }
    }

    fn body(self) -> &'static str {
        match self {
            Self::BackgroundRun => {
                "Du kannst dies in den Einstellungen unter „Beim Schließen im Infobereich weiterlaufen“ ändern."
            }
            Self::SignInEnded if cfg!(windows) => {
                "Ein Klick öffnet das Fenster, damit du dich neu anmelden kannst."
            }
            Self::SignInEnded => {
                "Öffne das Fenster über das Symbol im Infobereich, um dich neu anzumelden."
            }
        }
    }
}

/// It blocks the thread, thus call it outside of the UI thread.
/// `click_url`: the URL of a click (Windows).
pub fn show(
    notification: Notification,
    address: &SamAddress,
    settings_folder: &Path,
    click_url: Option<&str>,
) -> io::Result<()> {
    platform::show(notification, address, settings_folder, click_url)
}

#[cfg(windows)]
mod platform {
    use std::io;
    use std::path::Path;

    use companion_core::atomic_file::write_atomically;
    use companion_core::settings::SamAddress;
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::core::{HSTRING, h};
    use windows_registry::CURRENT_USER;

    use super::Notification;
    use crate::command_line::ProgramCommand;

    /// A SAM address that is not the address of the build adds its folder
    /// name, like the entry of the autostart
    const APP_USER_MODEL_ID: &str = "SAM.DesktopCompanion";

    /// The 256 pixel image of `assets/windows/icon.ico`
    const ICON_PNG: &[u8] = include_bytes!("../assets/windows/notification-icon.png");
    const ICON_FILE_NAME: &str = "notification-icon.png";

    pub fn show(
        notification: Notification,
        address: &SamAddress,
        settings_folder: &Path,
        click_url: Option<&str>,
    ) -> io::Result<()> {
        let command = ProgramCommand::for_address(address)?;
        let app_user_model_id = match command.address_name() {
            None => APP_USER_MODEL_ID.to_owned(),
            Some(address_name) => format!("{APP_USER_MODEL_ID}.{address_name}"),
        };

        let icon_path = settings_folder.join(ICON_FILE_NAME);
        write_atomically(&icon_path, ICON_PNG)?;
        let key = CURRENT_USER
            .create(format!(
                r"Software\Classes\AppUserModelId\{app_user_model_id}"
            ))
            .map_err(io::Error::other)?;
        key.set_expand_string("DisplayName", command.display_name())
            .and_then(|()| key.set_expand_string("IconUri", icon_path.to_string_lossy()))
            .map_err(io::Error::other)?;

        // The windows crate joins the multithreaded apartment of COM on a
        // thread without COM
        show_toast(&app_user_model_id, notification, click_url).map_err(io::Error::other)
    }

    /// The text elements of the template `ToastGeneric`: the first one is the
    /// title. `SetInnerText` needs no escape of the text.
    fn show_toast(
        app_user_model_id: &str,
        notification: Notification,
        click_url: Option<&str>,
    ) -> windows::core::Result<()> {
        let document = XmlDocument::new()?;
        let toast = document.CreateElement(h!("toast"))?;
        if let Some(click_url) = click_url {
            toast.SetAttribute(h!("activationType"), h!("protocol"))?;
            toast.SetAttribute(h!("launch"), &HSTRING::from(click_url))?;
        }
        document.AppendChild(&toast)?;
        let visual = document.CreateElement(h!("visual"))?;
        toast.AppendChild(&visual)?;
        let binding = document.CreateElement(h!("binding"))?;
        binding.SetAttribute(h!("template"), h!("ToastGeneric"))?;
        visual.AppendChild(&binding)?;
        for text in [notification.title(), notification.body()] {
            let element = document.CreateElement(h!("text"))?;
            element.SetInnerText(&HSTRING::from(text))?;
            binding.AppendChild(&element)?;
        }

        let notification = ToastNotification::CreateToastNotification(&document)?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(app_user_model_id))?
            .Show(&notification)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;
    use std::io;
    use std::path::Path;

    use companion_core::settings::SamAddress;
    use zbus::Variant;

    use super::Notification;

    const SERVICE: &str = "org.freedesktop.Notifications";
    const OBJECT_PATH: &str = "/org/freedesktop/Notifications";

    /// The server chooses the time until the notification closes
    const DEFAULT_TIMEOUT: i32 = -1;

    pub fn show(
        notification: Notification,
        _address: &SamAddress,
        _settings_folder: &Path,
        _click_url: Option<&str>,
    ) -> io::Result<()> {
        // The arguments of `Notify`: the program name, the id of a
        // notification to replace (0: none), the icon, the summary, the body,
        // the actions, the hints and the timeout
        let arguments = (
            crate::PROGRAM_NAME,
            0_u32,
            "",
            notification.title(),
            notification.body(),
            Vec::<&str>::new(),
            HashMap::<&str, Variant<'_>>::new(),
            DEFAULT_TIMEOUT,
        );
        zbus::block_on(async {
            let connection = zbus::Connection::session().await?;
            connection
                .call_method(
                    Some(SERVICE),
                    OBJECT_PATH,
                    Some(SERVICE),
                    "Notify",
                    &arguments,
                )
                .await?;
            Ok::<(), zbus::Error>(())
        })
        .map_err(io::Error::other)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use std::io;
    use std::path::Path;

    use companion_core::settings::SamAddress;

    use super::Notification;

    pub fn show(
        _notification: Notification,
        _address: &SamAddress,
        _settings_folder: &Path,
        _click_url: Option<&str>,
    ) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
}
