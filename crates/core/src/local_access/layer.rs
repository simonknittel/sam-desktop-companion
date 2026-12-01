//! The local access layer (see "Local access layer" of the concept and
//! `localAccessLayer.ts` of SAM): the rules of `log_entries` for each log
//! entry type, the rule for the automatic upload (decision 27), and the
//! rules of the state capabilities.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use chrono::{DateTime, SubsecRound, Utc};

use super::storage::{
    InvalidCitizenIdError, LoadProblem, LocalAccessFile, StateCapabilities, TurnedOnAtByType,
};
use crate::log_file::{EntryWindow, LogFileRules, RawMatch};
use crate::protocol::StateCapabilityId;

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
}

/// The summary of the rule of a capability for the `announce` message
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityRuleSummary {
    pub is_on: bool,
    /// Only a part of the types is on
    pub is_filtered: bool,
}

/// The game writes its timestamps in milliseconds. Thus an entry in the same
/// millisecond as a time of the rules is not before it, like with the clock
/// of JavaScript.
fn to_milliseconds(time: DateTime<Utc>) -> DateTime<Utc> {
    time.trunc_subsecs(3)
}

/// All is off by default. A log entry goes up automatically only when:
///
/// - the program reads live, and the time of the entry is not before the
///   time since which it reads live (`reads_live_since`),
/// - its type is on, and its time is not before the time when the owner
///   turned the type on,
/// - no switch turned off the capability.
///
/// The time since which the program reads live is only in memory: the
/// start of the reading sets it, and the end of a switch sets it again. Thus
/// the entries of a time without a reading or with a switch never go up
/// automatically, also not after a restart. A different installation folder
/// restarts the reading.
///
/// A value of a state capability goes up only while the capability is on,
/// and no switch turned off the capability.
///
/// One copy of the program runs for each settings folder, thus the layer
/// keeps the rules in memory and writes each change to its file. After a
/// failed write, the rules go back to their default (all types and all
/// state capabilities off), like in the browser storage. Thus a failed write
/// never keeps a value that permits an upload.
#[derive(Debug)]
pub struct LocalAccessLayer {
    file: LocalAccessFile,
    oldest_type_by_type: HashMap<String, String>,
    /// One rule for all versions of a type, under its oldest version
    rule_types: HashSet<String>,
    turned_on_at_by_type: TurnedOnAtByType,
    state_capabilities: StateCapabilities,
    /// None while the program does not read live
    reads_live_since: Option<DateTime<Utc>>,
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

        let ((turned_on_at_by_type, state_capabilities), problem) = match file.load() {
            Ok(Some((stored_rules, state_capabilities))) => (
                (
                    to_rules(stored_rules, &oldest_type_by_type),
                    state_capabilities,
                ),
                None,
            ),
            Ok(None) => (Default::default(), None),
            Err(problem) => (Default::default(), Some(problem)),
        };

        let layer = Self {
            file,
            oldest_type_by_type,
            rule_types,
            turned_on_at_by_type,
            state_capabilities,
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
            .is_some_and(|rule_type| self.turned_on_at_by_type.contains_key(rule_type))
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
        let mut turned_on_at_by_type = self.turned_on_at_by_type.clone();
        for entry_type in entry_types {
            let Some(rule_type) = self.rule_type(entry_type) else {
                continue;
            };
            if is_on {
                turned_on_at_by_type
                    .entry(rule_type.to_owned())
                    .or_insert(to_milliseconds(now));
            } else {
                turned_on_at_by_type.remove(rule_type);
            }
        }

        self.set_rules(turned_on_at_by_type, self.state_capabilities.clone())
    }

    pub fn is_state_capability_on(&self, capability_id: StateCapabilityId) -> bool {
        self.state_capabilities.contains(&capability_id)
    }

    pub fn set_state_capability(
        &mut self,
        capability_id: StateCapabilityId,
        is_on: bool,
    ) -> io::Result<()> {
        let mut state_capabilities = self.state_capabilities.clone();
        if is_on {
            state_capabilities.insert(capability_id);
        } else {
            state_capabilities.remove(&capability_id);
        }
        self.set_rules(self.turned_on_at_by_type.clone(), state_capabilities)
    }

    /// A state capability has no filter
    pub fn state_rule_summary(&self, capability_id: StateCapabilityId) -> CapabilityRuleSummary {
        CapabilityRuleSummary {
            is_on: self.is_state_capability_on(capability_id),
            is_filtered: false,
        }
    }

    /// The values of the capability can go up now. Ask right before each
    /// send.
    pub fn permits_state_upload(&self, capability_id: StateCapabilityId) -> bool {
        self.relay_state != RelayUploadState::Stopped && self.is_state_capability_on(capability_id)
    }

    /// The time since which the program reads live. None while it does not
    /// read.
    pub fn reads_live_since(&self) -> Option<DateTime<Utc>> {
        self.reads_live_since
    }

    pub fn announcement_summary(&self) -> CapabilityRuleSummary {
        let on_count = self
            .rule_types
            .iter()
            .filter(|rule_type| self.turned_on_at_by_type.contains_key(*rule_type))
            .count();

        CapabilityRuleSummary {
            is_on: on_count > 0,
            is_filtered: on_count > 0 && on_count < self.rule_types.len(),
        }
    }

    /// The program starts to read the log, also with a different
    /// installation folder
    pub fn start_reading(&mut self, now: DateTime<Utc>) {
        self.reads_live_since = Some(to_milliseconds(now));
    }

    /// The program stops to read, for example at a sign-out or at a quit
    pub fn stop_reading(&mut self) {
        self.reads_live_since = None;
    }

    /// What the relay told: the `welcome` of each connection and the switch.
    /// When the uploads start again after a switch, the program reads live
    /// from this time: the entries of the time before never go up
    /// automatically.
    pub fn set_relay_state(&mut self, relay_state: RelayUploadState, now: DateTime<Utc>) {
        if self.relay_state == RelayUploadState::Stopped
            && relay_state == RelayUploadState::Accepting
            && self.reads_live_since.is_some()
        {
            self.reads_live_since = Some(to_milliseconds(now));
        }
        self.relay_state = relay_state;
    }

    /// The entry goes up automatically. Ask for the entries of each read, and
    /// again for the waiting entries right before each send: a switch or a
    /// type that turned off stops them. While the program waits for the
    /// `welcome`, the entries can go up, and wait in the queue of the
    /// runtime.
    pub fn goes_up_automatically(&self, entry: &RawMatch) -> bool {
        self.relay_state != RelayUploadState::Stopped && self.is_read_live(entry)
    }

    /// An entry of the type can go up after a confirmation of the owner, or
    /// while it waits for its send: the type is on, and no switch turned off
    /// the capability. It does not read the time since which the program
    /// reads live.
    pub fn permits_upload(&self, entry_type: &str) -> bool {
        self.relay_state != RelayUploadState::Stopped && self.is_log_entry_type_on(entry_type)
    }

    /// An entry for a request for older entries (decision 27): the entry is
    /// in the window, its type is on, and it does not go up automatically.
    /// The caller leaves out the entries that the relay has.
    pub fn is_older_entry(&self, entry: &RawMatch, window: &EntryWindow) -> bool {
        let is_in_window = window.start.is_none_or(|start| entry.event_at >= start)
            && window.end.is_none_or(|end| entry.event_at < end);
        is_in_window && self.is_log_entry_type_on(&entry.entry_type) && !self.is_read_live(entry)
    }

    /// The program read the entry live, while its type was on
    fn is_read_live(&self, entry: &RawMatch) -> bool {
        let Some(reads_live_since) = self.reads_live_since else {
            return false;
        };
        let Some(&turned_on_at) = self
            .rule_type(&entry.entry_type)
            .and_then(|rule_type| self.turned_on_at_by_type.get(rule_type))
        else {
            return false;
        };

        entry.event_at >= reads_live_since && entry.event_at >= turned_on_at
    }

    fn set_rules(
        &mut self,
        turned_on_at_by_type: TurnedOnAtByType,
        state_capabilities: StateCapabilities,
    ) -> io::Result<()> {
        if turned_on_at_by_type == self.turned_on_at_by_type
            && state_capabilities == self.state_capabilities
        {
            return Ok(());
        }
        self.turned_on_at_by_type = turned_on_at_by_type;
        self.state_capabilities = state_capabilities;

        // After a failed write, all is off and the file goes away. When the
        // removal also fails, the old file stays: the error of the write
        // tells the caller.
        let Err(error) = self
            .file
            .save(&self.turned_on_at_by_type, &self.state_capabilities)
        else {
            return Ok(());
        };
        self.turned_on_at_by_type.clear();
        self.state_capabilities.clear();
        let _ = self.file.remove();
        Err(error)
    }
}

/// A type that this version of the program does not know stays off
fn to_rules(
    stored_rules: TurnedOnAtByType,
    oldest_type_by_type: &HashMap<String, String>,
) -> TurnedOnAtByType {
    stored_rules
        .into_iter()
        .filter_map(|(entry_type, turned_on_at)| {
            let rule_type = oldest_type_by_type.get(&entry_type)?;
            Some((rule_type.clone(), turned_on_at))
        })
        .collect()
}
