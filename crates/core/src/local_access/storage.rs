//! The file of the local access layer (`localAccessStorage.ts` of SAM): the
//! rules for the log entry types and for the state capabilities of one
//! citizen

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

use crate::atomic_file::write_atomically;
use crate::protocol::StateCapabilityId;

/// A file of a different version gives the defaults
const STORAGE_VERSION: u32 = 1;

/// Far above the number of log entry types (50 in 2026-11)
const MAXIMUM_STORED_TYPE_RULES: usize = 1_000;

/// The longest type has 33 characters
const MAXIMUM_TYPE_LENGTH: usize = 100;

/// Far above the number of state capabilities (3 in 2026-11)
const MAXIMUM_STORED_STATE_CAPABILITIES: usize = 100;

/// Far above a file with the maximum number of rules (about 100 KB), so
/// that a broken file cannot fill the memory
const MAXIMUM_FILE_BYTES: u64 = 1024 * 1024;

const MAXIMUM_CITIZEN_ID_LENGTH: usize = 100;

/// The rules of the log entry types that are on, by their oldest version (see
/// `supersedes` of the patterns), with the time when the owner turned them
/// on. A type that is off has no item.
pub(crate) type TurnedOnAtByType = BTreeMap<String, DateTime<Utc>>;

/// The state capabilities that are on. A capability that is off has no item.
pub(crate) type StateCapabilities = BTreeSet<StateCapabilityId>;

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
    /// A file of a program without the states has no item. A capability that
    /// this version of the program does not know stays off.
    #[serde(default)]
    state_capabilities: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredTypeRule {
    /// The oldest version of the type
    #[serde(rename = "type")]
    entry_type: String,
    turned_on_at: String,
}

/// Like `toISOString()` of JavaScript
fn to_iso_date(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn to_time(iso_date: &str, field: &'static str) -> Result<DateTime<Utc>, LoadProblem> {
    DateTime::parse_from_rfc3339(iso_date)
        .map(|date_time| date_time.with_timezone(&Utc))
        .map_err(|_| LoadProblem::InvalidValue(field))
}

/// The file of the local access layer of one citizen in a settings folder.
/// Each citizen has a separate file, thus a citizen never uploads with the
/// rules of a different citizen on the same computer.
#[derive(Debug)]
pub(crate) struct LocalAccessFile {
    path: PathBuf,
}

/// The citizen id is a part of the file name. The browser runtime has the
/// same limit.
pub(crate) fn is_valid_citizen_id(citizen_id: &str) -> bool {
    (1..=MAXIMUM_CITIZEN_ID_LENGTH).contains(&citizen_id.len())
        && citizen_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

impl LocalAccessFile {
    pub fn new(settings_folder: &Path, citizen_id: &str) -> Result<Self, InvalidCitizenIdError> {
        if !is_valid_citizen_id(citizen_id) {
            return Err(InvalidCitizenIdError);
        }

        Ok(Self {
            path: settings_folder.join(format!("local_access_layer_{citizen_id}.json")),
        })
    }

    /// `None` when there is no file. The types are not checked against the
    /// patterns yet.
    pub fn load(&self) -> Result<Option<(TurnedOnAtByType, StateCapabilities)>, LoadProblem> {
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

    pub fn save(
        &self,
        turned_on_at_by_type: &TurnedOnAtByType,
        state_capabilities: &StateCapabilities,
    ) -> io::Result<()> {
        let bytes = serde_json::to_vec(&to_stored_file(turned_on_at_by_type, state_capabilities))
            .map_err(io::Error::other)?;
        write_atomically(&self.path, &bytes)
    }

    /// No file gives the defaults: all types off. Thus a failed save does
    /// not keep an old file that permits an upload.
    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

fn validate(stored: StoredFile) -> Result<(TurnedOnAtByType, StateCapabilities), LoadProblem> {
    if stored.version != STORAGE_VERSION {
        return Err(LoadProblem::InvalidValue("version"));
    }
    if stored.log_entry_types.len() > MAXIMUM_STORED_TYPE_RULES {
        return Err(LoadProblem::InvalidValue("log_entry_types"));
    }
    if stored.state_capabilities.len() > MAXIMUM_STORED_STATE_CAPABILITIES {
        return Err(LoadProblem::InvalidValue("state_capabilities"));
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
    let state_capabilities = stored
        .state_capabilities
        .iter()
        .filter_map(|capability_id| StateCapabilityId::from_protocol_value(capability_id))
        .collect();
    Ok((turned_on_at_by_type, state_capabilities))
}

fn to_stored_file(
    turned_on_at_by_type: &TurnedOnAtByType,
    state_capabilities: &StateCapabilities,
) -> StoredFile {
    StoredFile {
        version: STORAGE_VERSION,
        log_entry_types: turned_on_at_by_type
            .iter()
            .map(|(entry_type, &turned_on_at)| StoredTypeRule {
                entry_type: entry_type.clone(),
                turned_on_at: to_iso_date(turned_on_at),
            })
            .collect(),
        state_capabilities: state_capabilities
            .iter()
            .map(|capability_id| capability_id.as_str().to_owned())
            .collect(),
    }
}
