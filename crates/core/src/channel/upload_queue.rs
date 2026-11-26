//! `UploadQueue` of the browser runtime: the feed entries that wait for the
//! upload, and the batches that wait for their `ack`. Each batch is in one of
//! the two places only, thus a resend after a reconnect makes no duplicate.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::protocol::{
    FeedEntriesContent, FeedEntriesSource, LogEntry, MessageId, SharedDefinitions, UpMessage,
    UpMessageBody,
};

use super::CHANNEL_PROTOCOL_VERSION;

#[derive(Clone, Debug)]
pub(crate) struct QueuedBatch {
    pub(crate) source: FeedEntriesSource,
    /// The queue adds entries to the last waiting batch while it has space
    pub(crate) entries: Vec<LogEntry>,
    /// The bytes of the full `feed_entries` message
    byte_length: usize,
}

pub(crate) struct AddedEntries {
    /// The oldest waiting batches that the queue removed to stay in its limit
    pub(crate) dropped_batches: Vec<QueuedBatch>,
    /// The entries that do not fit into one message
    pub(crate) too_large_entry_count: usize,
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
    let message = UpMessage::new(
        UpMessageBody::FeedEntries(FeedEntriesContent {
            source: source.clone(),
            entries: Vec::new(),
        }),
        CHANNEL_PROTOCOL_VERSION,
    );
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

pub(crate) struct UploadQueue {
    definitions: Arc<SharedDefinitions>,
    maximum_entry_count: usize,
    /// In the order of the upload
    waiting_batches: VecDeque<QueuedBatch>,
    /// In the order of the sending
    sent_batches: Vec<(MessageId, QueuedBatch)>,
    entry_count: usize,
}

impl UploadQueue {
    pub(crate) fn new(definitions: Arc<SharedDefinitions>, maximum_entry_count: usize) -> Self {
        Self {
            definitions,
            maximum_entry_count,
            waiting_batches: VecDeque::new(),
            sent_batches: Vec::new(),
            entry_count: 0,
        }
    }

    /// The waiting and the sent entries
    pub(crate) fn entry_count(&self) -> usize {
        self.entry_count
    }

    /// Adds the entries in batches of the maximum of the capability, each
    /// below the maximum message size. When the queue is full, it removes the
    /// oldest waiting batches.
    pub(crate) fn add(
        &mut self,
        source: &FeedEntriesSource,
        entries: Vec<LogEntry>,
    ) -> AddedEntries {
        let maximum_entries_per_batch = self
            .definitions
            .capability(source.capability_id)
            .maximum_entries_per_batch;
        let maximum_message_bytes = self.definitions.relay_limits().maximum_message_bytes;
        let empty_batch_byte_length = get_empty_batch_byte_length(source);
        let mut too_large_entry_count = 0;

        for entry in entries {
            let entry_byte_length = get_entry_byte_length(&entry);
            if empty_batch_byte_length.saturating_add(entry_byte_length) > maximum_message_bytes {
                too_large_entry_count += 1;
                continue;
            }

            match self.waiting_batches.back_mut() {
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
                _ => self.waiting_batches.push_back(QueuedBatch {
                    source: source.clone(),
                    entries: vec![entry],
                    byte_length: empty_batch_byte_length + entry_byte_length,
                }),
            }

            self.entry_count += 1;
        }

        let mut dropped_batches = Vec::new();
        while self.entry_count > self.maximum_entry_count {
            let Some(oldest_batch) = self.waiting_batches.pop_front() else {
                break;
            };
            self.entry_count -= oldest_batch.entries.len();
            dropped_batches.push(oldest_batch);
        }

        AddedEntries {
            dropped_batches,
            too_large_entry_count,
        }
    }

    /// Takes all waiting batches out of the queue. `restore_waiting()` puts
    /// back the batches that continue to wait. The entry count includes them.
    pub(crate) fn take_waiting(&mut self) -> VecDeque<QueuedBatch> {
        std::mem::take(&mut self.waiting_batches)
    }

    pub(crate) fn restore_waiting(&mut self, batches: VecDeque<QueuedBatch>) {
        self.waiting_batches = batches;
    }

    /// For a taken batch that leaves the queue
    pub(crate) fn remove_entries(&mut self, entry_count: usize) {
        self.entry_count = self.entry_count.saturating_sub(entry_count);
    }

    /// Keeps only the given entries of a taken batch
    pub(crate) fn keep_entries(&mut self, batch: &mut QueuedBatch, entries: Vec<LogEntry>) {
        self.remove_entries(batch.entries.len().saturating_sub(entries.len()));
        batch.byte_length = get_batch_byte_length(&batch.source, &entries);
        batch.entries = entries;
    }

    pub(crate) fn mark_sent(&mut self, message_id: MessageId, batch: QueuedBatch) {
        self.sent_batches.push((message_id, batch));
    }

    /// Removes the batch of an `ack`. None for a different message.
    pub(crate) fn take_sent(&mut self, message_id: &MessageId) -> Option<QueuedBatch> {
        let position = self
            .sent_batches
            .iter()
            .position(|(sent_message_id, _)| sent_message_id == message_id)?;
        let (_, batch) = self.sent_batches.remove(position);
        self.remove_entries(batch.entries.len());
        Some(batch)
    }

    /// Puts a refused batch back to the front, to send it again
    pub(crate) fn return_to_front(&mut self, batch: QueuedBatch) {
        self.entry_count += batch.entries.len();
        self.waiting_batches.push_front(batch);
    }

    /// Puts the batches without an `ack` back to the front, after a lost
    /// connection
    pub(crate) fn return_sent(&mut self) {
        for (_, batch) in self.sent_batches.drain(..).rev() {
            self.waiting_batches.push_front(batch);
        }
    }
}
