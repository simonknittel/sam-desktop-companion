//! The items of an upload from the wait for the connection to their `ack`.
//! Each item is in one of the two places only, thus a resend after a
//! reconnect makes no duplicate. The queues of the feed entries, of the
//! frame blocks and of the action results add their own rules.

use std::collections::VecDeque;

use crate::protocol::MessageId;

pub(crate) struct AcknowledgedQueue<Item> {
    /// In the order of the upload
    pub(crate) waiting: VecDeque<Item>,
    /// The items without an `ack`, in the order of the send
    sent: Vec<(MessageId, Item)>,
}

impl<Item> Default for AcknowledgedQueue<Item> {
    fn default() -> Self {
        Self {
            waiting: VecDeque::new(),
            sent: Vec::new(),
        }
    }
}

impl<Item> AcknowledgedQueue<Item> {
    pub(crate) fn sent_count(&self) -> usize {
        self.sent.len()
    }

    /// No item waits or waits for its `ack`
    pub(crate) fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.sent.is_empty()
    }

    pub(crate) fn mark_sent(&mut self, message_id: MessageId, item: Item) {
        self.sent.push((message_id, item));
    }

    /// Removes the item of an `ack`. None for a different message.
    pub(crate) fn take_sent(&mut self, message_id: &MessageId) -> Option<Item> {
        let position = self
            .sent
            .iter()
            .position(|(sent_message_id, _)| sent_message_id == message_id)?;
        Some(self.sent.remove(position).1)
    }

    /// A refused item goes up again before the other waiting items
    pub(crate) fn return_to_front(&mut self, item: Item) {
        self.waiting.push_front(item);
    }

    /// After the end of a connection: the items without an `ack` wait for
    /// the next connection, in their order
    pub(crate) fn return_sent(&mut self) {
        for (_, item) in self.sent.drain(..).rev() {
            self.waiting.push_front(item);
        }
    }

    /// Removes all items
    pub(crate) fn drain(&mut self) -> impl Iterator<Item = Item> + '_ {
        let sent = self.sent.drain(..).map(|(_, item)| item);
        sent.chain(self.waiting.drain(..))
    }
}
