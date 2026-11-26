//! The own log entries in memory (`ownEntryStore.ts` of SAM). The reader
//! gives each line only one time, thus the store keeps the entries of the
//! log folder for the upload after a start and for the requests for older
//! entries.

use std::collections::HashMap;
use std::sync::Arc;

use crate::local_access::LocalAccessEntry;
use crate::log_file::RawMatch;

/// `MAXIMUM_OWN_ENTRIES` of the browser runtime. The entries of 14 days of
/// play are usually far below it. Without the groups of the match, one entry
/// uses less than 2 KB.
pub(crate) const MAXIMUM_OWN_ENTRIES: usize = 50_000;

/// Above the limit, the store removes the oldest entries down to 90 % of the
/// limit. Thus it sorts the entries only one time for many new entries.
const ENTRIES_KEPT_AFTER_PRUNE: usize = MAXIMUM_OWN_ENTRIES / 10 * 9;

/// A match without its groups: the runtime does not read them
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct OwnEntry {
    pub entry_type: String,
    pub iso_date: String,
    /// With the IP marker
    pub raw_line: String,
    /// The key of the entry
    pub hash: String,
    pub line_number: u64,
}

impl From<RawMatch> for OwnEntry {
    fn from(raw_match: RawMatch) -> Self {
        Self {
            entry_type: raw_match.entry_type,
            iso_date: raw_match.iso_date,
            raw_line: raw_match.raw_line,
            hash: raw_match.hash,
            line_number: raw_match.line_number,
        }
    }
}

impl LocalAccessEntry for Arc<OwnEntry> {
    fn entry_type(&self) -> &str {
        &self.entry_type
    }

    fn iso_date(&self) -> &str {
        &self.iso_date
    }

    fn key(&self) -> &str {
        &self.hash
    }
}

pub(crate) struct AppendedEntries {
    /// The entries that the store did not have
    pub added: Vec<Arc<OwnEntry>>,
    /// The keys of the entries that left the store above its limit
    pub removed_keys: Vec<String>,
}

/// The own entries of the log folder, by their key
#[derive(Default)]
pub(crate) struct OwnEntryStore {
    entries: HashMap<String, Arc<OwnEntry>>,
    pruned_until: Option<String>,
}

impl OwnEntryStore {
    /// The time (`iso_date`) of the newest entry that left the store above
    /// its limit. The store can miss entries up to this time, and the reader
    /// does not read them again. None: no entry left the store.
    pub fn pruned_until(&self) -> Option<&str> {
        self.pruned_until.as_deref()
    }

    pub fn get(&self, key: &str) -> Option<&Arc<OwnEntry>> {
        self.entries.get(key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.entries.keys()
    }

    pub fn values(&self) -> impl Iterator<Item = &Arc<OwnEntry>> {
        self.entries.values()
    }

    /// For a different log folder
    pub fn clear(&mut self) {
        self.entries.clear();
        self.pruned_until = None;
    }

    /// A match can come a second time: only a new key adds an entry
    pub fn append(&mut self, matches: Vec<RawMatch>) -> AppendedEntries {
        let mut added = Vec::new();
        for raw_match in matches {
            if self.entries.contains_key(&raw_match.hash) {
                continue;
            }
            let entry = Arc::new(OwnEntry::from(raw_match));
            self.entries.insert(entry.hash.clone(), Arc::clone(&entry));
            added.push(entry);
        }

        let removed_keys = self.prune();
        if !removed_keys.is_empty() {
            added.retain(|entry| self.entries.contains_key(&entry.hash));
        }
        AppendedEntries {
            added,
            removed_keys,
        }
    }

    /// Removes the oldest entries above the limit, and returns their keys
    fn prune(&mut self) -> Vec<String> {
        if self.entries.len() <= MAXIMUM_OWN_ENTRIES {
            return Vec::new();
        }

        let mut entries_by_age: Vec<&Arc<OwnEntry>> = self.entries.values().collect();
        // The game writes all timestamps in one format, thus the text order is
        // the time order
        entries_by_age.sort_by(|first, second| {
            first
                .iso_date
                .cmp(&second.iso_date)
                .then(first.line_number.cmp(&second.line_number))
        });
        let pruned_entries: Vec<Arc<OwnEntry>> = entries_by_age
            [..self.entries.len() - ENTRIES_KEPT_AFTER_PRUNE]
            .iter()
            .map(|entry| Arc::clone(entry))
            .collect();

        for entry in &pruned_entries {
            self.entries.remove(&entry.hash);
        }
        if let Some(newest_pruned_entry) = pruned_entries.last()
            && self
                .pruned_until
                .as_ref()
                .is_none_or(|pruned_until| newest_pruned_entry.iso_date > *pruned_until)
        {
            self.pruned_until = Some(newest_pruned_entry.iso_date.clone());
        }
        pruned_entries
            .into_iter()
            .map(|entry| entry.hash.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{ENTRIES_KEPT_AFTER_PRUNE, MAXIMUM_OWN_ENTRIES, OwnEntryStore};
    use crate::log_file::RawMatch;

    fn raw_match(second: usize) -> RawMatch {
        let iso_date = format!(
            "2026-11-{:02}T{:02}:{:02}:{:02}.000Z",
            1 + second / 86_400,
            second / 3_600 % 24,
            second / 60 % 60,
            second % 60
        );
        RawMatch {
            entry_type: "joinPu".to_owned(),
            raw_line: format!("<{iso_date}> line {second}"),
            hash: format!("{second:064x}"),
            iso_date,
            groups: BTreeMap::new(),
            line_number: second as u64 + 1,
        }
    }

    /// The count of older entries refuses a window that can miss entries
    #[test]
    fn removes_the_oldest_entries_above_the_limit_and_tells_their_time() {
        let mut store = OwnEntryStore::default();
        let appended = store.append((0..MAXIMUM_OWN_ENTRIES).map(raw_match).collect());
        assert_eq!(appended.added.len(), MAXIMUM_OWN_ENTRIES);
        assert!(store.pruned_until().is_none());

        // A match that the store has does not count
        let appended = store.append(vec![raw_match(0), raw_match(MAXIMUM_OWN_ENTRIES)]);
        let removed_count = MAXIMUM_OWN_ENTRIES + 1 - ENTRIES_KEPT_AFTER_PRUNE;
        assert_eq!(appended.removed_keys.len(), removed_count);
        assert_eq!(appended.added.len(), 1);
        assert_eq!(store.values().count(), ENTRIES_KEPT_AFTER_PRUNE);
        assert_eq!(
            store.pruned_until(),
            Some(raw_match(removed_count - 1).iso_date.as_str())
        );
        assert!(store.get(&raw_match(removed_count).hash).is_some());
    }
}
