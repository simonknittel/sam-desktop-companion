//! The file of the local access layer (`localAccessStorage.ts` of SAM): the
//! rules for the log entry types and the live periods of one citizen

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat};
use serde::{Deserialize, Serialize};

use super::live_periods::{LivePeriod, LivePeriods};

/// A file of a different version gives the defaults
const STORAGE_VERSION: u32 = 1;

/// Far above the number of log entry types (50 in 2026-11)
const MAXIMUM_STORED_TYPE_RULES: usize = 1_000;

/// The longest type has 33 characters
const MAXIMUM_TYPE_LENGTH: usize = 100;

/// Far above `MAXIMUM_LIVE_PERIODS`, thus a file with more periods (for
/// example of a later version of the program) still gives its newest periods
const MAXIMUM_STORED_PERIODS: usize = 1_000;

/// Far above a file with the maximum number of rules and periods (about 200
/// KB), so that a broken file cannot fill the memory
const MAXIMUM_FILE_BYTES: u64 = 1024 * 1024;

const MAXIMUM_CITIZEN_ID_LENGTH: usize = 100;

/// The rules of the log entry types that are on, by their oldest version (see
/// `supersedes` of the patterns), with the time when the owner turned them
/// on. A type that is off has no item.
pub(crate) type TurnedOnAtByType = BTreeMap<String, i64>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StoredState {
    pub turned_on_at_by_type: TurnedOnAtByType,
    pub live_periods: LivePeriods,
}

#[derive(Debug, thiserror::Error)]
pub enum LoadProblem {
    #[error("the file of the local access layer cannot be read")]
    Unreadable(#[source] io::Error),
    #[error("the file of the local access layer is larger than {MAXIMUM_FILE_BYTES} bytes")]
    TooLarge,
    #[error("the file of the local access layer is not valid JSON of the expected structure")]
    InvalidJson(#[source] serde_json::Error),
    #[error("the file of the local access layer has a value that is not valid: {0}")]
    InvalidValue(&'static str),
}

#[derive(Debug, thiserror::Error)]
#[error(
    "a citizen id must have 1 to {MAXIMUM_CITIZEN_ID_LENGTH} ASCII letters, digits, `_` or `-`"
)]
pub struct InvalidCitizenIdError;

#[derive(Debug, Deserialize, Serialize)]
struct StoredFile {
    version: u32,
    log_entry_types: Vec<StoredTypeRule>,
    live_periods: StoredLivePeriods,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredTypeRule {
    /// The oldest version of the type
    #[serde(rename = "type")]
    entry_type: String,
    turned_on_at: String,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredLivePeriods {
    periods: Vec<StoredLivePeriod>,
    can_continue_last_period: bool,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredLivePeriod {
    started_at: String,
    ended_at: String,
}

/// Like `toISOString()` of JavaScript. An empty text for a time that chrono
/// cannot show: the load refuses it, and gives the defaults.
fn to_iso_date(time: i64) -> String {
    DateTime::from_timestamp_millis(time)
        .map(|date_time| date_time.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_default()
}

fn to_time(iso_date: &str, field: &'static str) -> Result<i64, LoadProblem> {
    DateTime::parse_from_rfc3339(iso_date)
        .map(|date_time| date_time.timestamp_millis())
        .map_err(|_| LoadProblem::InvalidValue(field))
}

/// The file of the local access layer of one citizen in a settings folder.
/// Each citizen has a separate file, thus a citizen never uploads with the
/// rules or the live periods of a different citizen on the same computer.
#[derive(Debug)]
pub(crate) struct LocalAccessFile {
    path: PathBuf,
    temporary_path: PathBuf,
}

impl LocalAccessFile {
    pub fn new(settings_folder: &Path, citizen_id: &str) -> Result<Self, InvalidCitizenIdError> {
        let is_valid_citizen_id = (1..=MAXIMUM_CITIZEN_ID_LENGTH).contains(&citizen_id.len())
            && citizen_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if !is_valid_citizen_id {
            return Err(InvalidCitizenIdError);
        }

        let file_name = format!("local_access_layer_{citizen_id}.json");
        Ok(Self {
            path: settings_folder.join(&file_name),
            temporary_path: settings_folder.join(format!("{file_name}.tmp")),
        })
    }

    /// `None` when there is no file
    pub fn load(&self) -> Result<Option<StoredFileContent>, LoadProblem> {
        let file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(LoadProblem::Unreadable(error)),
        };
        let mut bytes = Vec::new();
        file.take(MAXIMUM_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(LoadProblem::Unreadable)?;
        if bytes.len() as u64 > MAXIMUM_FILE_BYTES {
            return Err(LoadProblem::TooLarge);
        }

        let stored: StoredFile =
            serde_json::from_slice(&bytes).map_err(LoadProblem::InvalidJson)?;
        validate(stored).map(Some)
    }

    /// Writes a temporary file in the same folder and renames it, thus a crash
    /// never leaves a part of the file
    pub fn save(&self, state: &StoredState) -> io::Result<()> {
        let bytes = serde_json::to_vec(&to_stored_file(state)).map_err(io::Error::other)?;
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }

        let result = File::create(&self.temporary_path)
            .and_then(|mut file| {
                file.write_all(&bytes)?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&self.temporary_path, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(&self.temporary_path);
        }
        result
    }

    /// No file gives the defaults: all types off and no live period. Thus a
    /// failed save does not keep an old file that permits an upload.
    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

/// The values of a valid file. The types are not checked against the
/// patterns yet.
pub(crate) struct StoredFileContent {
    pub turned_on_at_by_type: Vec<(String, i64)>,
    pub live_periods: LivePeriods,
}

fn validate(stored: StoredFile) -> Result<StoredFileContent, LoadProblem> {
    if stored.version != STORAGE_VERSION {
        return Err(LoadProblem::InvalidValue("version"));
    }
    if stored.log_entry_types.len() > MAXIMUM_STORED_TYPE_RULES {
        return Err(LoadProblem::InvalidValue("log_entry_types"));
    }
    if stored.live_periods.periods.len() > MAXIMUM_STORED_PERIODS {
        return Err(LoadProblem::InvalidValue("periods"));
    }

    let turned_on_at_by_type = stored
        .log_entry_types
        .into_iter()
        .map(|rule| {
            if rule.entry_type.len() > MAXIMUM_TYPE_LENGTH {
                return Err(LoadProblem::InvalidValue("type"));
            }
            Ok((
                rule.entry_type,
                to_time(&rule.turned_on_at, "turned_on_at")?,
            ))
        })
        .collect::<Result<_, _>>()?;

    let periods = stored
        .live_periods
        .periods
        .iter()
        .map(|period| {
            Ok(LivePeriod {
                started_at: to_time(&period.started_at, "started_at")?,
                ended_at: to_time(&period.ended_at, "ended_at")?,
            })
        })
        .collect::<Result<_, LoadProblem>>()?;

    Ok(StoredFileContent {
        turned_on_at_by_type,
        live_periods: LivePeriods {
            periods,
            can_continue_last_period: stored.live_periods.can_continue_last_period,
        },
    })
}

fn to_stored_file(state: &StoredState) -> StoredFile {
    StoredFile {
        version: STORAGE_VERSION,
        log_entry_types: state
            .turned_on_at_by_type
            .iter()
            .map(|(entry_type, &turned_on_at)| StoredTypeRule {
                entry_type: entry_type.clone(),
                turned_on_at: to_iso_date(turned_on_at),
            })
            .collect(),
        live_periods: StoredLivePeriods {
            periods: state
                .live_periods
                .periods
                .iter()
                .map(|period| StoredLivePeriod {
                    started_at: to_iso_date(period.started_at),
                    ended_at: to_iso_date(period.ended_at),
                })
                .collect(),
            can_continue_last_period: state.live_periods.can_continue_last_period,
        },
    }
}
