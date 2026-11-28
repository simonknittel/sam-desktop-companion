//! The entries that wait for the channel (`outbox.ts` of SAM), and the
//! entries that the channel holds until the relay service accepted them

use std::collections::VecDeque;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};

use super::commands::OlderEntriesRequestId;
use super::entry_store::MAXIMUM_OWN_ENTRIES;
use crate::local_access::LocalAccessLayer;
use crate::log_file::RawMatch;
use crate::protocol::{IsoDateTime, LogEntry};

/// The outbox holds entries of the store, thus its limit is the limit of the
/// store. Above it, the oldest entries stay on the computer, for example
/// after a long time without a connection.
const MAXIMUM_OUTBOX_ENTRIES: usize = MAXIMUM_OWN_ENTRIES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UploadKind {
    /// The local access layer permits the entry without a question: it was
    /// read live
    Automatic,
    /// The owner confirmed the entry in the request for older entries
    Confirmed(OlderEntriesRequestId),
}

/// None for an entry that the relay service would refuse: a time that is
/// not valid, or a line number above the limit of the protocol
fn to_log_entry(entry: &RawMatch) -> Option<LogEntry> {
    let event_at = DateTime::parse_from_rfc3339(&entry.iso_date)
        .ok()?
        .with_timezone(&Utc)
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let line_number = i32::try_from(entry.line_number).ok()?;

    Some(LogEntry {
        entry_type: entry.entry_type.clone(),
        raw_line: entry.raw_line.clone(),
        event_at: IsoDateTime::parse(&event_at).ok()?,
        line_number: u32::try_from(line_number).ok()?,
        game_environment: entry.game_environment.clone(),
        game_build: entry.game_build.clone(),
    })
}

/// The entries of the runtime that wait for the channel, only in memory:
/// also while there is no connection, until the `welcome` of the next
/// connection. A quit or a crash loses them. The runtime gives the channel
/// only a few batches at a time. Thus the rules of the local access layer
/// apply again right before each send (a type that the owner turned off
/// stops its entries), and a large request for older entries does not fill
/// the queue of the channel.
#[derive(Default)]
pub(crate) struct Outbox {
    entries: VecDeque<(Arc<RawMatch>, UploadKind)>,
    /// The outbox dropped entries since it was last empty. Thus the
    /// diagnostics log gets one warning, not one for each read.
    has_dropped_entries: bool,
}

impl Outbox {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn count_of(&self, kind: UploadKind) -> usize {
        self.entries
            .iter()
            .filter(|(_, entry_kind)| *entry_kind == kind)
            .count()
    }

    /// Above the limit of the outbox, the oldest entries leave it
    pub fn add(&mut self, entries: impl IntoIterator<Item = Arc<RawMatch>>, kind: UploadKind) {
        self.entries
            .extend(entries.into_iter().map(|entry| (entry, kind)));
        let excess_count = self.entries.len().saturating_sub(MAXIMUM_OUTBOX_ENTRIES);
        if excess_count == 0 {
            return;
        }
        self.entries.drain(..excess_count);
        if !self.has_dropped_entries {
            self.has_dropped_entries = true;
            tracing::warn!(
                limit = MAXIMUM_OUTBOX_ENTRIES,
                "the queue of the upload is full: the oldest entries stay on the computer"
            );
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.has_dropped_entries = false;
    }

    pub fn remove(&mut self, kind: UploadKind) {
        self.entries.retain(|(_, entry_kind)| *entry_kind != kind);
        self.forget_drops_when_empty();
    }

    fn forget_drops_when_empty(&mut self) {
        if self.entries.is_empty() {
            self.has_dropped_entries = false;
        }
    }

    /// Takes the oldest entries, and gives those that the local access layer
    /// permits right before the send: an automatic entry must still go up
    /// automatically, and a confirmed entry needs a type that is on and a
    /// capability that no switch turned off.
    pub fn take_sendable(
        &mut self,
        count: usize,
        layer: &LocalAccessLayer,
    ) -> Vec<(UploadKind, LogEntry)> {
        let taken: Vec<(Arc<RawMatch>, UploadKind)> = self
            .entries
            .drain(..count.min(self.entries.len()))
            .collect();
        self.forget_drops_when_empty();

        let automatic_entries = layer.select_automatic_uploads(
            taken
                .iter()
                .filter(|(_, kind)| *kind == UploadKind::Automatic)
                .map(|(entry, _)| entry),
        );
        let confirmed_entries = taken
            .iter()
            .filter(|(entry, kind)| {
                matches!(kind, UploadKind::Confirmed(_)) && layer.permits_upload(&entry.entry_type)
            })
            .map(|(entry, kind)| (*kind, entry));

        automatic_entries
            .into_iter()
            .map(|entry| (UploadKind::Automatic, entry))
            .chain(confirmed_entries)
            .filter_map(|(kind, entry)| Some((kind, to_log_entry(entry)?)))
            .collect()
    }
}

/// The entries that the runtime gave to the channel, in their order. Each
/// entry leaves the channel with one event: accepted by the relay service, or
/// dropped. The events tell only a number of entries, thus the ledger takes
/// them in the order of the queue. A refused batch that the channel sends
/// again later can change the order: then the kinds of a few entries can be
/// wrong, but the numbers of all entries stay correct.
#[derive(Default)]
pub(crate) struct ChannelLedger {
    runs: VecDeque<(UploadKind, usize)>,
    entry_count: usize,
}

impl ChannelLedger {
    pub fn entry_count(&self) -> usize {
        self.entry_count
    }

    pub fn count_of(&self, kind: UploadKind) -> usize {
        self.runs
            .iter()
            .filter(|(run_kind, _)| *run_kind == kind)
            .map(|(_, count)| count)
            .sum()
    }

    pub fn record(&mut self, kind: UploadKind) {
        self.entry_count += 1;
        match self.runs.back_mut() {
            Some((last_kind, count)) if *last_kind == kind => *count += 1,
            _ => self.runs.push_back((kind, 1)),
        }
    }

    /// The kinds of the next `entry_count` entries
    pub fn settle(&mut self, mut entry_count: usize) -> Vec<(UploadKind, usize)> {
        let mut settled = Vec::new();
        while entry_count > 0 {
            let Some((kind, count)) = self.runs.front_mut() else {
                break;
            };
            let settled_count = entry_count.min(*count);
            settled.push((*kind, settled_count));
            *count -= settled_count;
            entry_count -= settled_count;
            self.entry_count -= settled_count;
            if *count == 0 {
                self.runs.pop_front();
            }
        }
        settled
    }
}
