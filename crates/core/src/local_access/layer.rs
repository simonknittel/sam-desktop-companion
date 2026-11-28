//! The local access layer (see "Local access layer" of the concept and
//! `localAccessLayer.ts` of SAM): the rules of `log_entries` for each log
//! entry type, and the rule for the automatic upload (decision 27).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use chrono::{DateTime, Utc};

use super::storage::{
    InvalidCitizenIdError, LoadProblem, LocalAccessFile, StoredFileContent, StoredState,
    TurnedOnAtByType,
};
use crate::log_file::{EntryWindow, LogFileRules};

/// The parts of a log entry that the rules read
pub trait LocalAccessEntry {
    fn entry_type(&self) -> &str;
    /// The time of the entry in ISO 8601
    fn iso_date(&self) -> &str;
    /// The key of the entry. The relay gives the keys of the entries that it
    /// has.
    fn key(&self) -> &str;
}

impl<Entry: LocalAccessEntry + ?Sized> LocalAccessEntry for &Entry {
    fn entry_type(&self) -> &str {
        (**self).entry_type()
    }

    fn iso_date(&self) -> &str {
        (**self).iso_date()
    }

    fn key(&self) -> &str {
        (**self).key()
    }
}

/// What the relay told the program about the uploads
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayUploadState {
    /// The program did not get the `welcome` of this connection yet, or the
    /// channel connects again: the entries wait in the queue of the runtime
    Unknown,
    /// The relay accepts the uploads
    Accepting,
    /// A switch turned off the capability (`program_turned_off`). No entry
    /// goes up automatically.
    Stopped,
    /// The connection ended without a new attempt (for example a refused
    /// token or no relay). No entry goes up automatically.
    Ended,
}

/// The summary of the rule of `log_entries` for the `announce` message
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityRuleSummary {
    pub is_on: bool,
    /// Only a part of the types is on
    pub is_filtered: bool,
}

/// `end` is exclusive
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryTimeRange {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// `None` for a text that is not a valid time. Such an entry never goes up
/// automatically.
fn to_entry_time(iso_date: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(iso_date)
        .ok()
        .map(|date_time| date_time.timestamp_millis())
}

/// The time range for the request of the keys that the relay has: from the
/// oldest to the newest entry (`getTimeRange` of SAM). `None` when no entry
/// has a valid time.
pub fn find_time_range<Entry: LocalAccessEntry>(entries: &[Entry]) -> Option<EntryTimeRange> {
    let times = entries
        .iter()
        .filter_map(|entry| to_entry_time(entry.iso_date()));
    let (start, end) = times.fold(None, |range, time| match range {
        None => Some((time, time)),
        Some((start, end)) => Some((time.min(start), time.max(end))),
    })?;

    Some(EntryTimeRange {
        start: DateTime::from_timestamp_millis(start)?,
        end: DateTime::from_timestamp_millis(end + 1)?,
    })
}

/// All is off by default. A log entry goes up automatically only when:
///
/// - the program reads live, and the time of the entry is not before the
///   time since which it reads live (`reads_live_since`),
/// - its type is on, and its time is not before the time when the owner
///   turned the type on,
/// - no switch turned off the capability, and the connection did not end.
///
/// The time since which the program reads live is only in memory: the
/// start of the reading sets it, and the end of a switch or of an ended
/// connection sets it again. Thus the entries of a time without a reading,
/// with a switch or with an ended connection never go up automatically, also
/// not after a restart. A different installation folder restarts the
/// reading.
///
/// One copy of the program runs for each settings folder, thus the layer
/// keeps the rules of the types in memory and writes each change to its
/// file. After a failed write, the rules go back to their default (all types
/// off), like in the browser storage. Thus a failed write never keeps a value
/// that permits an upload.
#[derive(Debug)]
pub struct LocalAccessLayer {
    file: LocalAccessFile,
    oldest_type_by_type: HashMap<String, String>,
    /// One rule for all versions of a type, under its oldest version
    rule_types: HashSet<String>,
    state: StoredState,
    /// In milliseconds since the epoch. None while the program does not read
    /// live.
    reads_live_since: Option<i64>,
    relay_state: RelayUploadState,
}

impl LocalAccessLayer {
    /// Loads the values of the citizen from the settings folder. A missing
    /// file gives the defaults. A file that cannot be read or is not valid
    /// also gives the defaults, and the problem: the next change replaces the
    /// file.
    pub fn load(
        settings_folder: &Path,
        citizen_id: &str,
        log_file_rules: &LogFileRules,
    ) -> Result<(Self, Option<LoadProblem>), InvalidCitizenIdError> {
        let file = LocalAccessFile::new(settings_folder, citizen_id)?;
        let oldest_type_by_type: HashMap<String, String> = log_file_rules
            .entry_types()
            .map(|(entry_type, oldest_type)| (entry_type.to_owned(), oldest_type.to_owned()))
            .collect();
        let rule_types = oldest_type_by_type.values().cloned().collect();

        let (state, problem) = match file.load() {
            Ok(Some(content)) => (to_state(content, &oldest_type_by_type), None),
            Ok(None) => (StoredState::default(), None),
            Err(problem) => (StoredState::default(), Some(problem)),
        };

        let layer = Self {
            file,
            oldest_type_by_type,
            rule_types,
            state,
            reads_live_since: None,
            relay_state: RelayUploadState::Unknown,
        };
        Ok((layer, problem))
    }

    fn rule_type(&self, entry_type: &str) -> Option<&str> {
        self.oldest_type_by_type.get(entry_type).map(String::as_str)
    }

    /// Each version of a type has the value of the rule of its oldest version
    pub fn is_log_entry_type_on(&self, entry_type: &str) -> bool {
        self.rule_type(entry_type)
            .is_some_and(|rule_type| self.state.turned_on_at_by_type.contains_key(rule_type))
    }

    /// Turns the types on or off. A type that turns on goes up automatically
    /// only with the entries from this time. A type that turns off loses its
    /// time: when it turns on again, its entries from before go up only on an
    /// explicit request. An unknown type has no effect.
    pub fn set_log_entry_types(
        &mut self,
        entry_types: &[&str],
        is_on: bool,
        now: DateTime<Utc>,
    ) -> io::Result<()> {
        let mut turned_on_at_by_type = self.state.turned_on_at_by_type.clone();
        for entry_type in entry_types {
            let Some(rule_type) = self.rule_type(entry_type) else {
                continue;
            };
            if is_on {
                turned_on_at_by_type
                    .entry(rule_type.to_owned())
                    .or_insert(now.timestamp_millis());
            } else {
                turned_on_at_by_type.remove(rule_type);
            }
        }

        self.set_turned_on_at_by_type(turned_on_at_by_type)
    }

    /// The time since which the program reads live. None while it does not
    /// read.
    pub fn reads_live_since(&self) -> Option<DateTime<Utc>> {
        DateTime::from_timestamp_millis(self.reads_live_since?)
    }

    pub fn announcement_summary(&self) -> CapabilityRuleSummary {
        let on_count = self
            .rule_types
            .iter()
            .filter(|rule_type| self.state.turned_on_at_by_type.contains_key(*rule_type))
            .count();

        CapabilityRuleSummary {
            is_on: on_count > 0,
            is_filtered: on_count > 0 && on_count < self.rule_types.len(),
        }
    }

    /// The program starts to read the log, also with a different
    /// installation folder
    pub fn start_reading(&mut self, now: DateTime<Utc>) {
        self.reads_live_since = Some(now.timestamp_millis());
    }

    /// The program stops to read, for example at a sign-out or at a quit
    pub fn stop_reading(&mut self) {
        self.reads_live_since = None;
    }

    /// What the relay told: the `welcome` of each connection, the switch, and
    /// the end of the connection. When the uploads start again after a switch
    /// or after an ended connection, the program reads live from this time:
    /// the entries of the time before never go up automatically.
    pub fn set_relay_state(&mut self, relay_state: RelayUploadState, now: DateTime<Utc>) {
        let was_upload_stopped = matches!(
            self.relay_state,
            RelayUploadState::Stopped | RelayUploadState::Ended
        );
        if was_upload_stopped
            && relay_state == RelayUploadState::Accepting
            && self.reads_live_since.is_some()
        {
            self.reads_live_since = Some(now.timestamp_millis());
        }
        self.relay_state = relay_state;
    }

    /// The entries that go up automatically. Call it for the entries of each
    /// read, and again for the waiting entries right before each send: a
    /// switch or a type that turned off stops them. While the program waits
    /// for the `welcome`, the entries can go up, and wait in the queue of the
    /// runtime.
    pub fn select_automatic_uploads<Entry: LocalAccessEntry>(
        &self,
        entries: impl IntoIterator<Item = Entry>,
    ) -> Vec<Entry> {
        if matches!(
            self.relay_state,
            RelayUploadState::Stopped | RelayUploadState::Ended
        ) {
            return Vec::new();
        }

        entries
            .into_iter()
            .filter(|entry| self.goes_up_automatically(entry))
            .collect()
    }

    /// An entry of the type can go up after a confirmation of the owner, or
    /// while it waits for its send: the type is on, and no switch turned off
    /// the capability. It does not read the time since which the program
    /// reads live.
    pub fn permits_upload(&self, entry_type: &str) -> bool {
        self.relay_state != RelayUploadState::Stopped && self.is_log_entry_type_on(entry_type)
    }

    /// The entries that `permits_upload` permits
    pub fn select_permitted_uploads<Entry: LocalAccessEntry>(
        &self,
        entries: impl IntoIterator<Item = Entry>,
    ) -> Vec<Entry> {
        entries
            .into_iter()
            .filter(|entry| self.permits_upload(entry.entry_type()))
            .collect()
    }

    /// The entries for a request for older entries (decision 27): the entries
    /// of the window whose types are on and which do not go up automatically.
    /// The caller leaves out the entries that the relay has. An entry without
    /// a valid time is in no window.
    pub fn select_older_entries<Entry: LocalAccessEntry>(
        &self,
        entries: impl IntoIterator<Item = Entry>,
        window: &EntryWindow,
    ) -> Vec<Entry> {
        let start = window.start.map(|start| start.timestamp_millis());
        let end = window.end.map(|end| end.timestamp_millis());

        entries
            .into_iter()
            .filter(|entry| {
                self.is_log_entry_type_on(entry.entry_type())
                    && to_entry_time(entry.iso_date()).is_some_and(|time| {
                        start.is_none_or(|start| time >= start) && end.is_none_or(|end| time < end)
                    })
                    && !self.goes_up_automatically(entry)
            })
            .collect()
    }

    fn goes_up_automatically(&self, entry: &impl LocalAccessEntry) -> bool {
        let Some(reads_live_since) = self.reads_live_since else {
            return false;
        };
        let Some(&turned_on_at) = self
            .rule_type(entry.entry_type())
            .and_then(|rule_type| self.state.turned_on_at_by_type.get(rule_type))
        else {
            return false;
        };
        let Some(time) = to_entry_time(entry.iso_date()) else {
            return false;
        };

        time >= reads_live_since && time >= turned_on_at
    }

    fn set_turned_on_at_by_type(
        &mut self,
        turned_on_at_by_type: TurnedOnAtByType,
    ) -> io::Result<()> {
        if turned_on_at_by_type == self.state.turned_on_at_by_type {
            return Ok(());
        }
        self.state.turned_on_at_by_type = turned_on_at_by_type;

        // After a failed write, all types are off and the file goes away.
        // When the removal also fails, the old file stays: the error of the
        // write tells the caller.
        let Err(error) = self.file.save(&self.state) else {
            return Ok(());
        };
        self.state.turned_on_at_by_type.clear();
        let _ = self.file.remove();
        Err(error)
    }
}

/// A type that this version of the program does not know stays off
fn to_state(
    content: StoredFileContent,
    oldest_type_by_type: &HashMap<String, String>,
) -> StoredState {
    let mut turned_on_at_by_type = TurnedOnAtByType::new();
    for (entry_type, turned_on_at) in content.turned_on_at_by_type {
        if let Some(rule_type) = oldest_type_by_type.get(&entry_type) {
            turned_on_at_by_type.insert(rule_type.clone(), turned_on_at);
        }
    }

    StoredState {
        turned_on_at_by_type,
    }
}
