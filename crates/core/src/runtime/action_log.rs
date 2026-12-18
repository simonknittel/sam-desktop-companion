//! The local action log: each action request of SAM with its result, as one
//! JSON line in `action_log.jsonl` in the settings folder (see "Action log"
//! of the concept of SAM). The file is the record of the machine, also when
//! the SAM deployment is compromised. At 1 MiB, the file becomes
//! `action_log.1.jsonl`, and a new file starts. Thus the log keeps at most
//! 2 MiB.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;

use crate::protocol::{ActionResult, ActionResultReason, MessageId};

const LOG_FILE_NAME: &str = "action_log.jsonl";
const ROTATED_LOG_FILE_NAME: &str = "action_log.1.jsonl";

/// Approximately 4,000 lines
const MAXIMUM_FILE_BYTES: u64 = 1024 * 1024;

/// One line of the log
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ActionLogRecord {
    /// When the request arrived
    pub(crate) received_at: String,
    /// When the runtime had the result
    pub(crate) completed_at: String,
    /// The citizen of the login that received the request
    pub(crate) citizen_id: String,
    pub(crate) request_id: MessageId,
    pub(crate) action_name: String,
    pub(crate) hold_milliseconds: Option<u32>,
    pub(crate) result: ActionResult,
    pub(crate) reason: Option<ActionResultReason>,
}

/// Like `toISOString()` of JavaScript
pub(crate) fn to_iso_date(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Clone, Debug)]
pub(crate) struct ActionLog {
    path: PathBuf,
    rotated_path: PathBuf,
    maximum_file_bytes: u64,
}

impl ActionLog {
    pub(crate) fn new(settings_folder: &Path) -> Self {
        Self {
            path: settings_folder.join(LOG_FILE_NAME),
            rotated_path: settings_folder.join(ROTATED_LOG_FILE_NAME),
            maximum_file_bytes: MAXIMUM_FILE_BYTES,
        }
    }

    /// Adds the line at the end of the file. A file at the size limit first
    /// replaces the previous rotated file. It writes to the file system: run
    /// it outside of the async tasks.
    pub(crate) fn append(&self, record: &ActionLogRecord) -> io::Result<()> {
        let mut line = serde_json::to_vec(record).map_err(io::Error::other)?;
        line.push(b'\n');

        match fs::metadata(&self.path) {
            Ok(metadata) if metadata.len() >= self.maximum_file_bytes => {
                fs::rename(&self.path, &self.rotated_path)?;
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }

        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        // One write for the line, thus a different reader never sees a part
        // of it on most file systems
        file.write_all(&line)?;
        file.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use chrono::{DateTime, Utc};

    use super::{ActionLog, ActionLogRecord, to_iso_date};
    use crate::protocol::{ActionResult, ActionResultReason, MessageId};
    use crate::test_support::TemporaryFolder;

    fn record(action_name: &str) -> ActionLogRecord {
        let time: DateTime<Utc> = "2026-12-18T15:00:00.250Z".parse().unwrap();
        ActionLogRecord {
            received_at: to_iso_date(time),
            completed_at: to_iso_date(time),
            citizen_id: "clhaw95yi0000jr08ybuvy137".to_owned(),
            request_id: MessageId::parse("0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10").unwrap(),
            action_name: action_name.to_owned(),
            hold_milliseconds: None,
            result: ActionResult::Failed,
            reason: Some(ActionResultReason::parse("rate_limited").unwrap()),
        }
    }

    #[test]
    fn writes_one_json_line_for_each_request() {
        let folder = TemporaryFolder::new("action-log");
        let log = ActionLog::new(folder.root());
        log.append(&record("v_lights_on")).unwrap();
        log.append(&record("v_lights_off")).unwrap();

        let text = fs::read_to_string(folder.path("action_log.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            r#"{"received_at":"2026-12-18T15:00:00.250Z","completed_at":"2026-12-18T15:00:00.250Z","citizen_id":"clhaw95yi0000jr08ybuvy137","request_id":"0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10","action_name":"v_lights_on","hold_milliseconds":null,"result":"failed","reason":"rate_limited"}"#
        );
    }

    #[test]
    fn a_full_file_replaces_the_rotated_file() {
        let folder = TemporaryFolder::new("action-log");
        let mut log = ActionLog::new(folder.root());
        log.maximum_file_bytes = 300;
        folder.write("action_log.1.jsonl", "oldest\n");

        // Each line has approximately 250 bytes: the second line goes into
        // the same file, the third line starts a new file
        for action_name in ["first", "second", "third"] {
            log.append(&record(action_name)).unwrap();
        }
        let rotated = fs::read_to_string(folder.path("action_log.1.jsonl")).unwrap();
        let current = fs::read_to_string(folder.path("action_log.jsonl")).unwrap();
        assert_eq!(rotated.lines().count(), 2);
        assert!(rotated.contains("\"first\"") && rotated.contains("\"second\""));
        assert_eq!(current.lines().count(), 1);
        assert!(current.contains("\"third\""));
    }
}
