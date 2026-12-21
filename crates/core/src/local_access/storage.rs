//! The file of the local access layer (`localAccessStorage.ts` of SAM): the
//! rules for the log entry types, the switch of the gRPC connector and the
//! switch of the game actions of one citizen

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::json_file::{JsonFileProblem, read, write};
use crate::protocol::{CitizenId, to_iso_text};

/// A file of a different version gives the defaults
const STORAGE_VERSION: u32 = 1;

/// Far above a file with all log entry types (about 5 KB), so that a
/// broken file cannot fill the memory. The layer ignores the unknown types.
const MAXIMUM_FILE_BYTES: u64 = 1024 * 1024;

/// The rules of the log entry types that are on, by their oldest version (see
/// `supersedes` of the patterns), with the time when the owner turned them
/// on. A type that is off has no item.
pub(crate) type TurnedOnAtByType = BTreeMap<String, DateTime<Utc>>;

/// The rules of the file. The default has all switches off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StoredRules {
    pub(crate) turned_on_at_by_type: TurnedOnAtByType,
    /// The time when the owner turned on the upload of the frames of the
    /// gRPC connector. None: the switch is off.
    pub(crate) grpc_upload_turned_on_at: Option<DateTime<Utc>>,
    /// The time when the owner permitted the actions from SAM
    /// (`game_actions`). None: the switch is off.
    pub(crate) game_actions_turned_on_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredFile {
    version: u32,
    log_entry_types: Vec<StoredTypeRule>,
    /// Null when the switch is off
    grpc_upload_turned_on_at: Option<String>,
    /// Null when the switch is off. A file of 0.2 and earlier does not have
    /// it: then the switch is off.
    #[serde(default)]
    game_actions_turned_on_at: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct StoredTypeRule {
    /// The oldest version of the type
    #[serde(rename = "type")]
    entry_type: String,
    turned_on_at: String,
}

fn to_time(iso_date: &str, field: &'static str) -> Result<DateTime<Utc>, JsonFileProblem> {
    DateTime::parse_from_rfc3339(iso_date)
        .map(|date_time| date_time.with_timezone(&Utc))
        .map_err(|_| JsonFileProblem::InvalidValue(field))
}

/// The file of the local access layer of one citizen in a settings folder.
/// Each citizen has a separate file, thus a citizen never uploads with the
/// rules of a different citizen on the same computer.
#[derive(Debug)]
pub(crate) struct LocalAccessFile {
    path: PathBuf,
}

impl LocalAccessFile {
    pub fn new(settings_folder: &Path, citizen_id: &CitizenId) -> Self {
        Self {
            path: settings_folder.join(format!("local_access_layer_{}.json", citizen_id.as_str())),
        }
    }

    /// `None` when there is no file. The types are not checked against the
    /// patterns yet.
    pub fn load(&self) -> Result<Option<StoredRules>, JsonFileProblem> {
        read::<StoredFile>(&self.path, MAXIMUM_FILE_BYTES)?
            .map(validate)
            .transpose()
    }

    pub fn save(&self, rules: &StoredRules) -> io::Result<()> {
        write(&self.path, &to_stored_file(rules))
    }

    /// No file gives the defaults: all types and the switch off. Thus a
    /// failed save does not keep an old file that permits an upload.
    pub fn remove(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }
}

fn validate(stored: StoredFile) -> Result<StoredRules, JsonFileProblem> {
    if stored.version != STORAGE_VERSION {
        return Err(JsonFileProblem::InvalidValue("version"));
    }

    let turned_on_at_by_type = stored
        .log_entry_types
        .into_iter()
        .map(|rule| {
            Ok((
                rule.entry_type,
                to_time(&rule.turned_on_at, "turned_on_at")?,
            ))
        })
        .collect::<Result<_, _>>()?;
    let grpc_upload_turned_on_at = stored
        .grpc_upload_turned_on_at
        .map(|turned_on_at| to_time(&turned_on_at, "grpc_upload_turned_on_at"))
        .transpose()?;
    let game_actions_turned_on_at = stored
        .game_actions_turned_on_at
        .map(|turned_on_at| to_time(&turned_on_at, "game_actions_turned_on_at"))
        .transpose()?;
    Ok(StoredRules {
        turned_on_at_by_type,
        grpc_upload_turned_on_at,
        game_actions_turned_on_at,
    })
}

fn to_stored_file(rules: &StoredRules) -> StoredFile {
    StoredFile {
        version: STORAGE_VERSION,
        log_entry_types: rules
            .turned_on_at_by_type
            .iter()
            .map(|(entry_type, &turned_on_at)| StoredTypeRule {
                entry_type: entry_type.clone(),
                turned_on_at: to_iso_text(turned_on_at),
            })
            .collect(),
        grpc_upload_turned_on_at: rules.grpc_upload_turned_on_at.map(to_iso_text),
        game_actions_turned_on_at: rules.game_actions_turned_on_at.map(to_iso_text),
    }
}
