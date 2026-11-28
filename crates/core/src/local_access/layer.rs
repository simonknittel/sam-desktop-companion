//! The local access layer (see "Local access layer" of the concept and
//! `localAccessLayer.ts` of SAM): the rules of `log_entries` for each log
//! entry type, and the rule for the upload (decision 27).

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use chrono::{DateTime, Utc};

use super::live_periods::{
    LivePeriods, OWN_HEARTBEAT_GAP_MILLISECONDS, RESTART_GAP_MILLISECONDS,
    continue_or_start_period, end_last_period, is_in_live_period, prune_live_periods,
};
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
    /// The program did not get the `welcome` of this run yet: no period
    /// starts, because the relay can have a switch that the program does not
    /// know
    Unknown,
    /// The relay accepts the uploads
    Accepting,
    /// A switch turned off the capability (`program_turned_off`). It removes
    /// all periods.
    Stopped,
    /// The connection ended without a new attempt (for example a refused
    /// token or no relay): the period ends without a continuation
    Ended,
}

/// How the reading ends
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadingEnd {
    /// The program quits while it reads: the owner quits it, the operating
    /// system ends the session, or an update restarts it. Like the close of
    /// the tab of the browser runtime: a next start within 30 seconds
    /// continues the period.
    Quit,
    /// The owner stops the reading or signs out, or the program lost the
    /// access to the log files. The period ends, and the next start starts a
    /// new period, also within 30 seconds. Thus the entries of the stopped
    /// time stay on the computer (decision 27).
    Stop,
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

/// `None` for a text that is not a valid time. Such an entry is in no
/// period.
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
/// - its type is on, and was on at the time of the entry,
/// - its time is in a live period,
/// - the relay told that it accepts the uploads.
///
/// One copy of the program runs for each settings folder, thus the layer
/// keeps its values in memory and writes each change to its file. Each
/// method that changes a value returns the error of the write. After a failed
/// write, the changed value goes back to its default (all types off, or no
/// live period), like in the browser storage. Thus a failed write never keeps
/// a value that permits an upload.
#[derive(Debug)]
pub struct LocalAccessLayer {
    file: LocalAccessFile,
    oldest_type_by_type: HashMap<String, String>,
    /// One rule for all versions of a type, under its oldest version
    rule_types: HashSet<String>,
    state: StoredState,
    /// The program reads the log
    is_reading: bool,
    relay_state: RelayUploadState,
    /// The program extends the last period with its heartbeats
    is_own_period_open: bool,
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
            is_reading: false,
            relay_state: RelayUploadState::Unknown,
            is_own_period_open: false,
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

    /// The start of the oldest stored live period. Only the entries from
    /// this time on can go up automatically. None without a live period.
    pub fn oldest_live_period_start(&self, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let live_periods = prune_live_periods(&self.state.live_periods, now.timestamp_millis());
        DateTime::from_timestamp_millis(live_periods.periods.first()?.started_at)
    }

    /// Removes all live periods: only the lines that the program reads live
    /// from now on go up automatically. For a different installation folder,
    /// because the periods are the times of the previous folder.
    pub fn remove_live_periods(&mut self) -> io::Result<()> {
        self.is_own_period_open = false;
        self.set_live_periods(LivePeriods::default())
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

    /// The program starts to read the log
    pub fn start_reading(&mut self, now: DateTime<Utc>) -> io::Result<()> {
        self.is_reading = true;
        self.update_periods(now, true)
    }

    /// Each `LIVE_PERIOD_HEARTBEAT_INTERVAL` while the program reads, and
    /// after a change of the rules
    pub fn heartbeat(&mut self, now: DateTime<Utc>) -> io::Result<()> {
        self.update_periods(now, true)
    }

    /// The program stops to read. Call it also when the program does not
    /// read, so that a next start does not continue the period of a previous
    /// run.
    pub fn stop_reading(&mut self, reading_end: ReadingEnd, now: DateTime<Utc>) -> io::Result<()> {
        self.is_reading = false;
        self.update_periods(now, reading_end == ReadingEnd::Quit)
    }

    /// What the relay told: the `welcome` of each connection, the switch, and
    /// the end of the connection
    pub fn set_relay_state(
        &mut self,
        relay_state: RelayUploadState,
        now: DateTime<Utc>,
    ) -> io::Result<()> {
        self.relay_state = relay_state;
        self.update_periods(now, true)
    }

    /// The entries that go up automatically now. Call it for the entries of
    /// each read, and again for the waiting entries before each send: a
    /// switch or a type that turned off stops them.
    pub fn select_automatic_uploads<Entry: LocalAccessEntry>(
        &self,
        entries: impl IntoIterator<Item = Entry>,
        now: DateTime<Utc>,
    ) -> Vec<Entry> {
        if self.relay_state != RelayUploadState::Accepting {
            return Vec::new();
        }

        let now = now.timestamp_millis();
        let live_periods = prune_live_periods(&self.state.live_periods, now);
        let is_last_period_open = self.is_last_period_open(&live_periods, now);

        entries
            .into_iter()
            .filter(|entry| self.goes_up_automatically(&live_periods, is_last_period_open, entry))
            .collect()
    }

    /// The first upload after a start: the entries that go up automatically
    /// (they can be in the stored live periods of a previous run) and that
    /// the relay does not have. `relay_keys` are the keys that the relay has
    /// in the time range of these entries (see `find_time_range`).
    pub fn select_first_uploads<Entry: LocalAccessEntry>(
        &self,
        entries: impl IntoIterator<Item = Entry>,
        relay_keys: &HashSet<String>,
        now: DateTime<Utc>,
    ) -> Vec<Entry> {
        self.select_automatic_uploads(entries, now)
            .into_iter()
            .filter(|entry| !relay_keys.contains(entry.key()))
            .collect()
    }

    /// An entry of the type can go up after a confirmation of the owner, or
    /// while it waits for its send: the type is on, and no switch turned off
    /// the capability. It does not read the live periods.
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
        now: DateTime<Utc>,
    ) -> Vec<Entry> {
        let now = now.timestamp_millis();
        let live_periods = prune_live_periods(&self.state.live_periods, now);
        let is_last_period_open = self.is_last_period_open(&live_periods, now);
        let start = window.start.map(|start| start.timestamp_millis());
        let end = window.end.map(|end| end.timestamp_millis());

        entries
            .into_iter()
            .filter(|entry| {
                self.is_log_entry_type_on(entry.entry_type())
                    && to_entry_time(entry.iso_date()).is_some_and(|time| {
                        start.is_none_or(|start| time >= start) && end.is_none_or(|end| time < end)
                    })
                    && !self.goes_up_automatically(&live_periods, is_last_period_open, entry)
            })
            .collect()
    }

    /// False when a switch removed the own period
    fn is_last_period_open(&self, live_periods: &LivePeriods, now: i64) -> bool {
        self.is_own_period_open
            && live_periods.can_continue_last_period
            && live_periods.periods.last().is_some_and(|last_period| {
                now - last_period.ended_at <= OWN_HEARTBEAT_GAP_MILLISECONDS
            })
    }

    fn goes_up_automatically(
        &self,
        live_periods: &LivePeriods,
        is_last_period_open: bool,
        entry: &impl LocalAccessEntry,
    ) -> bool {
        let Some(&turned_on_at) = self
            .rule_type(entry.entry_type())
            .and_then(|rule_type| self.state.turned_on_at_by_type.get(rule_type))
        else {
            return false;
        };
        let Some(time) = to_entry_time(entry.iso_date()) else {
            return false;
        };

        time >= turned_on_at && is_in_live_period(live_periods, time, is_last_period_open)
    }

    /// Brings the periods in line with the reading, the switches and the
    /// clock. `can_continue`: false when the end of the reading must not let
    /// a next start continue the last period (see `ReadingEnd`).
    fn update_periods(&mut self, now: DateTime<Utc>, can_continue: bool) -> io::Result<()> {
        let now = now.timestamp_millis();

        // When the capability is on again, only the lines that the program
        // reads live from then on go up automatically (decision 27)
        if self.relay_state == RelayUploadState::Stopped {
            self.is_own_period_open = false;
            return self.set_live_periods(LivePeriods::default());
        }

        let live_periods = prune_live_periods(&self.state.live_periods, now);
        let is_open_wanted = self.is_reading && self.relay_state == RelayUploadState::Accepting;
        let is_own_period_still_open =
            self.is_own_period_open && live_periods.can_continue_last_period;
        let gap_limit = if is_own_period_still_open {
            OWN_HEARTBEAT_GAP_MILLISECONDS
        } else {
            RESTART_GAP_MILLISECONDS
        };

        let next_live_periods = if is_open_wanted {
            continue_or_start_period(&live_periods, now, gap_limit)
        } else if is_own_period_still_open {
            // Only a quit lets a next start continue the period
            end_last_period(
                &live_periods,
                now,
                gap_limit,
                can_continue && self.relay_state == RelayUploadState::Accepting,
            )
        } else if !can_continue {
            // A stop before the period opened (for example a period of the
            // previous run): no start can continue it
            LivePeriods {
                can_continue_last_period: false,
                ..live_periods
            }
        } else {
            live_periods
        };

        self.is_own_period_open = is_open_wanted;
        self.set_live_periods(prune_live_periods(&next_live_periods, now))
    }

    fn set_turned_on_at_by_type(
        &mut self,
        turned_on_at_by_type: TurnedOnAtByType,
    ) -> io::Result<()> {
        if turned_on_at_by_type == self.state.turned_on_at_by_type {
            return Ok(());
        }
        self.state.turned_on_at_by_type = turned_on_at_by_type;
        self.save(|state| state.turned_on_at_by_type.clear())
    }

    fn set_live_periods(&mut self, live_periods: LivePeriods) -> io::Result<()> {
        if live_periods == self.state.live_periods {
            return Ok(());
        }
        self.state.live_periods = live_periods;
        self.save(|state| state.live_periods = LivePeriods::default())
    }

    /// Writes only a changed value. After a failed write, `reset_changed_value`
    /// sets the changed value to its default, and the file goes away. When
    /// the removal also fails, the old file stays: the error of the write
    /// tells the caller.
    fn save(&mut self, reset_changed_value: impl FnOnce(&mut StoredState)) -> io::Result<()> {
        let Err(error) = self.file.save(&self.state) else {
            return Ok(());
        };
        reset_changed_value(&mut self.state);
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
        live_periods: content.live_periods,
    }
}
