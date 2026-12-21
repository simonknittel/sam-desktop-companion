//! The own log entries in memory (`ownEntryStore.ts` of SAM). The reader
//! gives each line only one time, thus the store keeps the entries of the
//! installation folder for the requests for older entries.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};

use crate::log_file::RawMatch;

/// The own entries of the installation folder, by their key
pub(crate) struct OwnEntryStore {
    entries: HashMap<String, Arc<RawMatch>>,
    pruned_until: Option<DateTime<Utc>>,
    /// `maximum_own_entries` of the runtime limits. The entries of 14 days
    /// of play are usually far below it. One entry uses less than 2 KB.
    maximum_entries: usize,
}

impl OwnEntryStore {
    pub fn new(maximum_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            pruned_until: None,
            maximum_entries,
        }
    }

    /// Above the limit, the store removes the oldest entries down to 90 % of
    /// the limit. Thus it sorts the entries only one time for many new
    /// entries.
    fn kept_after_prune(&self) -> usize {
        self.maximum_entries / 10 * 9
    }

    /// The time of the newest entry that left the store above its limit. The
    /// store can miss entries up to this time, and the reader does not read
    /// them again. None: no entry left the store.
    pub fn pruned_until(&self) -> Option<DateTime<Utc>> {
        self.pruned_until
    }

    pub fn values(&self) -> impl Iterator<Item = &Arc<RawMatch>> {
        self.entries.values()
    }

    /// For a different installation folder
    pub fn clear(&mut self) {
        self.entries.clear();
        self.pruned_until = None;
    }

    /// The entries that the store did not have. A match can come a second
    /// time: only a new key adds an entry.
    pub fn append(&mut self, matches: Vec<RawMatch>) -> Vec<Arc<RawMatch>> {
        let mut added = Vec::new();
        for raw_match in matches {
            if self.entries.contains_key(&raw_match.hash) {
                continue;
            }
            let entry = Arc::new(raw_match);
            self.entries.insert(entry.hash.clone(), Arc::clone(&entry));
            added.push(entry);
        }

        if self.prune() {
            added.retain(|entry| self.entries.contains_key(&entry.hash));
        }
        added
    }

    /// Removes the oldest entries above the limit. True when it removed
    /// entries.
    fn prune(&mut self) -> bool {
        if self.entries.len() <= self.maximum_entries {
            return false;
        }

        let mut entries_by_age: Vec<&Arc<RawMatch>> = self.entries.values().collect();
        entries_by_age.sort_by_key(|entry| (entry.event_at, entry.line_number));
        let pruned_entries: Vec<Arc<RawMatch>> = entries_by_age
            [..self.entries.len() - self.kept_after_prune()]
            .iter()
            .map(|entry| Arc::clone(entry))
            .collect();

        for entry in &pruned_entries {
            self.entries.remove(&entry.hash);
        }
        if let Some(newest_pruned_entry) = pruned_entries.last()
            && self
                .pruned_until
                .is_none_or(|pruned_until| newest_pruned_entry.event_at > pruned_until)
        {
            self.pruned_until = Some(newest_pruned_entry.event_at);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, TimeDelta};

    use super::OwnEntryStore;
    use crate::log_file::RawMatch;

    fn raw_match(second: usize) -> RawMatch {
        let event_at = "2026-11-01T00:00:00Z".parse::<DateTime<_>>().unwrap()
            + TimeDelta::seconds(second as i64);
        RawMatch {
            entry_type: "joinPu".to_owned(),
            raw_line: format!("<{event_at}> line {second}"),
            hash: format!("{second:064x}"),
            event_at,
            line_number: second as u64 + 1,
            game_environment: None,
            game_build: None,
        }
    }

    /// The count of older entries refuses a window that can miss entries
    #[test]
    fn removes_the_oldest_entries_above_the_limit_and_tells_their_time() {
        const MAXIMUM_ENTRIES: usize = 1_000;
        let mut store = OwnEntryStore::new(MAXIMUM_ENTRIES);
        let added = store.append((0..MAXIMUM_ENTRIES).map(raw_match).collect());
        assert_eq!(added.len(), MAXIMUM_ENTRIES);
        assert!(store.pruned_until().is_none());

        // A match that the store has does not count
        let added = store.append(vec![raw_match(0), raw_match(MAXIMUM_ENTRIES)]);
        let kept_count = 900;
        let removed_count = MAXIMUM_ENTRIES + 1 - kept_count;
        assert_eq!(added.len(), 1);
        assert_eq!(store.values().count(), kept_count);
        assert_eq!(
            store.pruned_until(),
            Some(raw_match(removed_count - 1).event_at)
        );
        let oldest_kept = raw_match(removed_count);
        assert!(store.values().any(|entry| entry.hash == oldest_kept.hash));
    }
}
