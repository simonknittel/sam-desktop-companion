//! The URL scheme of the desktop companion (decision 37 of the Remote Control
//! Program): a link in SAM opens the window of the program. Each website can
//! open such a link, thus a URL only shows the window:
//!
//! - the settings URL (the open URL of the shared definitions with the path
//!   `/settings`) shows the window with the tab "Einstellungen". A click on
//!   the notification of the first run in the background opens it on
//!   Windows.
//! - each other URL of the scheme, also the open URL, shows the window like
//!   a start without a URL.
//!
//! The program registers the scheme for the user at each start. One scheme
//! has one program: the last start wins, also for a different SAM address.

use std::io;

use companion_core::protocol::SharedDefinitions;
use companion_core::settings::SamAddress;
use url::Url;

use crate::command_line::{ProgramCommand, display_name};

/// The path of the settings URL after the path of the open URL
const SETTINGS_PATH: &str = "/settings";

/// The path without a trailing slash
fn path_without_trailing_slash(url: &Url) -> &str {
    let path = url.path();
    path.strip_suffix('/').unwrap_or(path)
}

/// The URL scheme of the shared definitions with its settings URL
#[derive(Clone, Debug)]
pub struct UrlScheme {
    open_url: Url,
    settings_url: Url,
}

impl UrlScheme {
    /// From the shared definitions that are compiled into the program. None
    /// when their open URL is not a URL of their scheme: a defect of the
    /// program.
    pub fn load() -> Option<Self> {
        let definitions = SharedDefinitions::load().ok()?;
        let open_url = Url::parse(definitions.desktop_companion_open_url()).ok()?;
        if open_url.scheme() != definitions.desktop_companion_url_scheme() {
            return None;
        }
        let mut settings_url = open_url.clone();
        settings_url.set_path(&format!(
            "{}{SETTINGS_PATH}",
            path_without_trailing_slash(&open_url)
        ));
        Some(Self {
            open_url,
            settings_url,
        })
    }

    pub fn scheme(&self) -> &str {
        self.open_url.scheme()
    }

    pub fn open_url(&self) -> String {
        self.open_url.to_string()
    }

    pub fn settings_url(&self) -> String {
        self.settings_url.to_string()
    }

    /// True for the settings URL, also with a trailing slash. A different
    /// host, a different path, a query or a fragment makes it a different
    /// URL.
    pub fn is_settings_url(&self, argument: &str) -> bool {
        let Ok(mut url) = Url::parse(argument.trim()) else {
            return false;
        };
        let path = path_without_trailing_slash(&url).to_owned();
        url.set_path(&path);
        url == self.settings_url
    }

    /// Registers the scheme for the user, without the rights of an
    /// administrator
    pub fn register(&self, address: &SamAddress) -> io::Result<()> {
        platform::register(
            self.scheme(),
            &display_name(address),
            &ProgramCommand::for_address(address)?,
        )
    }
}

/// The `Default Applications` of `mimeapps.list`: the handler of the MIME
/// type is the desktop file. The other lines stay.
#[cfg(any(target_os = "linux", test))]
fn set_default_application(content: &str, mime_type: &str, desktop_file: &str) -> String {
    const SECTION: &str = "[Default Applications]";

    let entry = format!("{mime_type}={desktop_file};");
    let mut lines: Vec<&str> = Vec::new();
    let mut is_in_section = false;
    let mut is_written = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if is_in_section && !is_written {
                lines.push(&entry);
                is_written = true;
            }
            is_in_section = trimmed == SECTION;
            lines.push(line);
            continue;
        }
        let is_entry_of_type = trimmed
            .split_once('=')
            .is_some_and(|(key, _)| key.trim() == mime_type);
        if is_in_section && is_entry_of_type {
            if !is_written {
                lines.push(&entry);
                is_written = true;
            }
            continue;
        }
        lines.push(line);
    }
    if !is_written {
        if !is_in_section {
            lines.push(SECTION);
        }
        lines.push(&entry);
    }

    let mut result = lines.join("\n");
    result.push('\n');
    result
}

/// The desktop file has the name of the application id of the window, thus
/// a desktop on Wayland shows its name and its icon for the window
#[cfg(any(target_os = "linux", test))]
fn desktop_entry(scheme: &str, name: &str, command: &ProgramCommand) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nIcon={}\nExec={} %u\nTerminal=false\nNoDisplay=true\nMimeType=x-scheme-handler/{scheme};\n",
        crate::APP_ID,
        command.desktop_entry_exec()
    )
}

#[cfg(windows)]
mod platform {
    use std::io;

    use windows_registry::CURRENT_USER;

    use crate::command_line::ProgramCommand;

    /// `name`: the name of the program with the SAM address
    pub fn register(scheme: &str, name: &str, command: &ProgramCommand) -> io::Result<()> {
        let class_key = format!(r"Software\Classes\{scheme}");
        let register = || -> windows_registry::Result<()> {
            let class = CURRENT_USER.create(&class_key)?;
            class.set_string("", format!("URL:{name}"))?;
            class.set_string("URL Protocol", "")?;
            CURRENT_USER
                .create(format!(r"{class_key}\DefaultIcon"))?
                .set_string("", format!("\"{}\",0", command.program_path().display()))?;
            CURRENT_USER
                .create(format!(r"{class_key}\shell\open\command"))?
                .set_string("", format!("{} \"%1\"", command.windows_command_line()))
        };
        register().map_err(io::Error::other)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;
    use std::io;

    use companion_core::atomic_file::write_atomically;
    use directories::BaseDirs;

    use super::{desktop_entry, set_default_application};
    use crate::command_line::ProgramCommand;
    use crate::{APP_ID, ICON_PNG};

    /// The icon of the desktop file, in the icon theme `hicolor` of the
    /// user. The program writes it only when it changed, not at each start.
    fn write_icon(base_folders: &BaseDirs) -> io::Result<()> {
        let path = base_folders
            .data_dir()
            .join("icons/hicolor/256x256/apps")
            .join(format!("{APP_ID}.png"));
        if fs::read(&path).is_ok_and(|content| content == ICON_PNG) {
            return Ok(());
        }
        write_atomically(&path, ICON_PNG)
    }

    pub fn register(scheme: &str, name: &str, command: &ProgramCommand) -> io::Result<()> {
        let base_folders = BaseDirs::new()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home folder"))?;
        // The scheme also works without the icon: then the desktop shows a
        // generic icon
        if let Err(error) = write_icon(&base_folders) {
            tracing::warn!(%error, "the icon of the program was not written");
        }
        let desktop_file_name = format!("{APP_ID}.desktop");
        write_atomically(
            &base_folders
                .data_dir()
                .join("applications")
                .join(&desktop_file_name),
            desktop_entry(scheme, name, command).as_bytes(),
        )?;

        let mime_apps_path = base_folders.config_dir().join("mimeapps.list");
        let content = match fs::read_to_string(&mime_apps_path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error),
        };
        let changed = set_default_application(
            &content,
            &format!("x-scheme-handler/{scheme}"),
            &desktop_file_name,
        );
        if changed == content {
            return Ok(());
        }
        write_atomically(&mime_apps_path, changed.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn only_the_settings_url_selects_a_tab() {
        let url_scheme = UrlScheme::load().unwrap();
        let scheme = url_scheme.scheme().to_owned();

        for url in [
            format!("{scheme}://open/settings"),
            format!("{scheme}://open/settings/"),
            format!("{}://open/settings", scheme.to_uppercase()),
            url_scheme.settings_url(),
        ] {
            assert!(url_scheme.is_settings_url(&url), "{url}");
        }

        for other in [
            format!("{scheme}://open"),
            format!("{scheme}://open/settings/start"),
            format!("{scheme}://open/settings?tab=1"),
            format!("{scheme}://open/settings#start"),
            format!("{scheme}://open/Settings"),
            format!("{scheme}://open/settingsx"),
            format!("{scheme}://open/settings//"),
            format!("{scheme}://settings"),
            format!("{scheme}://user@open/settings"),
            format!("{scheme}://open:1/settings"),
            format!("{scheme}:open/settings"),
            "https://open/settings".to_owned(),
            "not a URL".to_owned(),
        ] {
            assert!(!url_scheme.is_settings_url(&other), "{other}");
        }
    }

    #[test]
    fn the_scheme_handler_starts_the_program_with_the_url() {
        let address = SamAddress::parse("http://localhost:3000").unwrap();
        let windows_command = ProgramCommand::new(&address, PathBuf::from(r"C:\Programs\sam.exe"));
        let linux_command = ProgramCommand::new(&address, PathBuf::from("/opt/sam/sam"));

        assert_eq!(
            format!("{} \"%1\"", windows_command.windows_command_line()),
            r#""C:\Programs\sam.exe" --sam-base-url http://localhost:3000 "%1""#
        );
        assert_eq!(
            desktop_entry(
                "sam-desktop-companion",
                &display_name(&address),
                &linux_command
            ),
            "[Desktop Entry]\nType=Application\nName=SAM Desktop Companion (http_localhost_3000)\nIcon=sam-desktop-companion\nExec=/opt/sam/sam --sam-base-url http://localhost:3000 %u\nTerminal=false\nNoDisplay=true\nMimeType=x-scheme-handler/sam-desktop-companion;\n"
        );
    }

    #[test]
    fn sets_the_default_handler_and_keeps_the_other_lines() {
        let mime_type = "x-scheme-handler/sam-desktop-companion";
        let file = "sam-desktop-companion.desktop";

        assert_eq!(
            set_default_application("", mime_type, file),
            "[Default Applications]\nx-scheme-handler/sam-desktop-companion=sam-desktop-companion.desktop;\n"
        );
        assert_eq!(
            set_default_application(
                "[Added Associations]\ntext/plain=editor.desktop;\n\n[Default Applications]\nx-scheme-handler/sam-desktop-companion=old.desktop;\ntext/html=browser.desktop;\n",
                mime_type,
                file
            ),
            "[Added Associations]\ntext/plain=editor.desktop;\n\n[Default Applications]\nx-scheme-handler/sam-desktop-companion=sam-desktop-companion.desktop;\ntext/html=browser.desktop;\n"
        );
        assert_eq!(
            set_default_application(
                "[Default Applications]\ntext/html=browser.desktop;\n[Added Associations]\n",
                mime_type,
                file
            ),
            "[Default Applications]\ntext/html=browser.desktop;\nx-scheme-handler/sam-desktop-companion=sam-desktop-companion.desktop;\n[Added Associations]\n"
        );
    }
}
