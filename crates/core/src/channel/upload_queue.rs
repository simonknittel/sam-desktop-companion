//! `UploadQueue` of the browser runtime: the batches of the feed entries
//! that wait for the upload or for their `ack`

use crate::protocol::{
    FeedEntriesContent, FeedEntriesSource, LogEntry, SharedDefinitions, UpMessage, UpMessageBody,
};

use super::acknowledged_queue::AcknowledgedQueue;

#[derive(Clone, Debug)]
pub(crate) struct QueuedBatch {
    pub(crate) source: FeedEntriesSource,
    /// The queue adds entries to the last waiting batch while it has space
    pub(crate) entries: Vec<LogEntry>,
    /// The bytes of the full `feed_entries` message
    byte_length: usize,
}

impl QueuedBatch {
    pub(crate) fn keep_entries(&mut self, entries: Vec<LogEntry>) {
        self.byte_length = get_batch_byte_length(&self.source, &entries);
        self.entries = entries;
    }
}

/// The bytes of the entry in a message. An entry that cannot be serialized
/// does not fit into a message.
fn get_entry_byte_length(entry: &LogEntry) -> usize {
    serde_json::to_string(entry).map_or(usize::MAX, |text| text.len())
}

/// The bytes of a `feed_entries` message without entries. Each message id has
/// the same length. Each entry adds its own bytes, and each entry after the
/// first adds one comma.
fn get_empty_batch_byte_length(source: &FeedEntriesSource) -> usize {
    let message = UpMessage::new(UpMessageBody::FeedEntries(FeedEntriesContent {
        source: source.clone(),
        entries: Vec::new(),
    }));
    serde_json::to_string(&message).map_or(usize::MAX, |text| text.len())
}

fn get_batch_byte_length(source: &FeedEntriesSource, entries: &[LogEntry]) -> usize {
    entries.iter().enumerate().fold(
        get_empty_batch_byte_length(source),
        |byte_length, (index, entry)| {
            byte_length
                .saturating_add(usize::from(index > 0))
                .saturating_add(get_entry_byte_length(entry))
        },
    )
}

pub(crate) type UploadQueue = AcknowledgedQueue<QueuedBatch>;

impl UploadQueue {
    /// Adds the entries in batches of the maximum of the capability, each
    /// below the maximum message size. Gives the number of the entries that
    /// do not fit into one message: they do not go into the queue.
    pub(crate) fn add(
        &mut self,
        definitions: &SharedDefinitions,
        source: &FeedEntriesSource,
        entries: Vec<LogEntry>,
    ) -> usize {
        // `log_entries` is the only feed capability
        let maximum_entries_per_batch = definitions.log_entries_limits().maximum_entries_per_batch;
        let maximum_message_bytes = definitions.relay_limits().maximum_message_bytes;
        let empty_batch_byte_length = get_empty_batch_byte_length(source);
        let mut too_large_entry_count = 0;

        for entry in entries {
            let entry_byte_length = get_entry_byte_length(&entry);
            if empty_batch_byte_length.saturating_add(entry_byte_length) > maximum_message_bytes {
                too_large_entry_count += 1;
                continue;
            }

            match self.waiting.back_mut() {
                Some(last_batch)
                    if last_batch.source == *source
                        && last_batch.entries.len() < maximum_entries_per_batch
                        && last_batch
                            .byte_length
                            .saturating_add(1)
                            .saturating_add(entry_byte_length)
                            <= maximum_message_bytes =>
                {
                    last_batch.entries.push(entry);
                    last_batch.byte_length += 1 + entry_byte_length;
                }
                _ => self.waiting.push_back(QueuedBatch {
                    source: source.clone(),
                    entries: vec![entry],
                    byte_length: empty_batch_byte_length + entry_byte_length,
                }),
            }
        }

        too_large_entry_count
    }
}
