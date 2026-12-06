//! The settings file of a settings folder

use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::PathBuf;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use super::folder::SettingsFolder;
use crate::atomic_file::write_atomically;
use crate::protocol::RuntimeId;

const SETTINGS_FILE_NAME: &str = "settings.json";

/// A file of a different version gives the defaults
const SETTINGS_VERSION: u32 = 1;

/// Far above the size of the settings, so that a broken file cannot fill the
/// memory
const MAXIMUM_FILE_BYTES: u64 = 64 * 1024;

/// Its `Debug` output does not contain the path of the installation folder,
/// because the path contains the name of the user
#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    /// Made once for each settings folder
    pub runtime_id: RuntimeId,
    /// The installation folder of Star Citizen, for example
    /// `…\Roberts Space Industries\StarCitizen`
    pub installation_folder: Option<PathBuf>,
    /// The program has an entry in the autostart of the user
    pub starts_with_system: bool,
    /// Closing the window keeps the program running in the tray. Off:
    /// closing the window quits the program.
    pub keeps_running_in_tray: bool,
    /// The program showed the notification of its first run in the
    /// background
    pub background_notification_shown_at: Option<DateTime<Utc>>,
    /// The main window at its last close
    pub main_window: Option<WindowPlacement>,
    /// The version of the last notification of an update, for example
    /// `0.3.0`. Each version gets only one notification.
    pub update_notification_version: Option<String>,
}

/// The position and the height of a window in logical pixels. The width of
/// the main window is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub height: u32,
}

impl fmt::Debug for Settings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Settings")
            .field("runtime_id", &self.runtime_id)
            .field(
                "has_installation_folder",
                &self.installation_folder.is_some(),
            )
            .field("starts_with_system", &self.starts_with_system)
            .field("keeps_running_in_tray", &self.keeps_running_in_tray)
            .field(
                "background_notification_shown_at",
                &self.background_notification_shown_at,
            )
            .field("main_window", &self.main_window)
            .field(
                "update_notification_version",
                &self.update_notification_version,
            )
            .finish()
    }
}

impl Settings {
    /// A new runtime id, no installation folder, and the autostart and the
    /// run in the tray off
    fn new() -> Self {
        Self {
            runtime_id: RuntimeId::generate(),
            installation_folder: None,
            starts_with_system: false,
            keeps_running_in_tray: false,
            background_notification_shown_at: None,
            main_window: None,
            update_notification_version: None,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsProblem {
    #[error("the settings file cannot be read")]
    Unreadable(#[source] io::Error),
    #[error("the settings file is larger than {MAXIMUM_FILE_BYTES} bytes")]
    TooLarge,
    #[error("the settings file is not valid JSON of the expected structure")]
    InvalidJson(#[source] serde_json::Error),
    #[error("the settings file has a value that is not valid: {0}")]
    InvalidValue(&'static str),
    #[error("the settings file cannot be written")]
    NotWritten(#[source] io::Error),
}

/// The settings, and the problem of the file. With a problem, the settings
/// are the defaults (except after [`SettingsProblem::NotWritten`]).
#[derive(Debug)]
pub struct LoadedSettings {
    pub settings: Settings,
    pub problem: Option<SettingsProblem>,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredSettings {
    version: u32,
    runtime_id: String,
    #[serde(default)]
    installation_folder: Option<PathBuf>,
    #[serde(default)]
    starts_with_system: bool,
    #[serde(default)]
    keeps_running_in_tray: bool,
    /// RFC 3339. A value that is not valid gives `None`: the program then
    /// shows the notification again, and keeps the other settings.
    #[serde(default)]
    background_notification_shown_at: Option<String>,
    #[serde(default)]
    main_window: Option<WindowPlacement>,
    #[serde(default)]
    update_notification_version: Option<String>,
}

#[derive(Debug)]
pub struct SettingsFile {
    path: PathBuf,
}

impl SettingsFile {
    pub fn new(folder: &SettingsFolder) -> Self {
        Self {
            path: folder.path().join(SETTINGS_FILE_NAME),
        }
    }

    /// Without a file or with a broken file: the defaults with a new runtime
    /// id. The load writes them at once, thus the runtime id stays the same
    /// at the next start.
    pub fn load(&self) -> LoadedSettings {
        let (settings, load_problem) = match self.read() {
            Ok(Some(settings)) => {
                return LoadedSettings {
                    settings,
                    problem: None,
                };
            }
            Ok(None) => (Settings::new(), None),
            Err(problem) => (Settings::new(), Some(problem)),
        };

        let save_problem = self.save(&settings).err().map(SettingsProblem::NotWritten);
        LoadedSettings {
            settings,
            problem: load_problem.or(save_problem),
        }
    }

    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let stored = StoredSettings {
            version: SETTINGS_VERSION,
            runtime_id: settings.runtime_id.as_str().to_owned(),
            installation_folder: settings.installation_folder.clone(),
            starts_with_system: settings.starts_with_system,
            keeps_running_in_tray: settings.keeps_running_in_tray,
            background_notification_shown_at: settings
                .background_notification_shown_at
                .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true)),
            main_window: settings.main_window,
            update_notification_version: settings.update_notification_version.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&stored).map_err(io::Error::other)?;
        write_atomically(&self.path, &bytes)
    }

    /// `None` when there is no file
    fn read(&self) -> Result<Option<Settings>, SettingsProblem> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(SettingsProblem::Unreadable(error)),
        };
        let mut bytes = Vec::new();
        file.take(MAXIMUM_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(SettingsProblem::Unreadable)?;
        if bytes.len() as u64 > MAXIMUM_FILE_BYTES {
            return Err(SettingsProblem::TooLarge);
        }

        let stored: StoredSettings =
            serde_json::from_slice(&bytes).map_err(SettingsProblem::InvalidJson)?;
        if stored.version != SETTINGS_VERSION {
            return Err(SettingsProblem::InvalidValue("version"));
        }
        let runtime_id = RuntimeId::parse(&stored.runtime_id)
            .map_err(|_| SettingsProblem::InvalidValue("runtime_id"))?;

        Ok(Some(Settings {
            runtime_id,
            installation_folder: stored.installation_folder,
            starts_with_system: stored.starts_with_system,
            keeps_running_in_tray: stored.keeps_running_in_tray,
            background_notification_shown_at: stored
                .background_notification_shown_at
                .and_then(|time| DateTime::parse_from_rfc3339(&time).ok())
                .map(|time| time.with_timezone(&Utc)),
            main_window: stored.main_window,
            update_notification_version: stored.update_notification_version,
        }))
    }
}
