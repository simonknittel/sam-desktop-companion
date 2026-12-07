//! The batches of a queue that wait for their `ack`

use crate::protocol::MessageId;

/// In the order of the sending
pub(crate) struct SentBatches<Batch> {
    batches: Vec<(MessageId, Batch)>,
}

impl<Batch> Default for SentBatches<Batch> {
    fn default() -> Self {
        Self {
            batches: Vec::new(),
        }
    }
}

impl<Batch> SentBatches<Batch> {
    pub(crate) fn push(&mut self, message_id: MessageId, batch: Batch) {
        self.batches.push((message_id, batch));
    }

    /// Removes the batch of an `ack`. None for a different message.
    pub(crate) fn take(&mut self, message_id: &MessageId) -> Option<Batch> {
        let position = self
            .batches
            .iter()
            .position(|(sent_message_id, _)| sent_message_id == message_id)?;
        let (_, batch) = self.batches.remove(position);
        Some(batch)
    }

    /// Removes all batches, in the order of the sending
    pub(crate) fn drain(&mut self) -> impl DoubleEndedIterator<Item = Batch> + '_ {
        self.batches.drain(..).map(|(_, batch)| batch)
    }
}
