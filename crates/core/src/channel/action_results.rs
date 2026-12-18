//! The results of the action requests until their `ack`. The channel keeps
//! a result for a short time, also across a reconnect, and sends it again
//! after the next `welcome` (see "Protocol" of the concept of SAM: a late
//! result replaces an `expired` in the action log of SAM).

use std::collections::VecDeque;
use std::time::Duration;

use tokio::time::Instant;

use super::sent_batches::SentBatches;
use crate::protocol::{ActionResultContent, MessageId};

/// A result without an `ack` after this time does not go up. The relay
/// service gives `expired` to the requester after the time to live of the
/// request (at most 10 seconds).
pub(super) const ACTION_RESULT_LIFETIME: Duration = Duration::from_secs(2 * 60);

/// The relay service limits the action requests, thus few results wait.
/// Above the limit, the oldest result does not go up.
const MAXIMUM_KEPT_ACTION_RESULTS: usize = 100;

/// The results without an `ack` on the connection. The data lane of the
/// relay service holds 8 messages.
const MAXIMUM_SENT_ACTION_RESULTS: usize = 4;

#[derive(Clone, Debug)]
pub(super) struct KeptResult {
    pub(super) content: ActionResultContent,
    kept_until: Instant,
}

#[derive(Default)]
pub(super) struct ActionResultQueue {
    waiting: VecDeque<KeptResult>,
    sent: SentBatches<KeptResult>,
    sent_count: usize,
}

impl ActionResultQueue {
    /// False when the oldest waiting result had to go
    pub(super) fn push(&mut self, content: ActionResultContent, now: Instant) -> bool {
        self.waiting.push_back(KeptResult {
            content,
            kept_until: now + ACTION_RESULT_LIFETIME,
        });
        if self.waiting.len() + self.sent_count > MAXIMUM_KEPT_ACTION_RESULTS {
            self.waiting.pop_front();
            return false;
        }
        true
    }

    /// The next result that can go up now. It removes the results after
    /// their lifetime.
    pub(super) fn take_next(&mut self, now: Instant) -> Option<KeptResult> {
        if self.sent_count >= MAXIMUM_SENT_ACTION_RESULTS {
            return None;
        }
        while let Some(result) = self.waiting.pop_front() {
            if result.kept_until > now {
                return Some(result);
            }
            tracing::warn!("an action result got no ack of the relay service in time");
        }
        None
    }

    pub(super) fn mark_sent(&mut self, message_id: MessageId, result: KeptResult) {
        self.sent.push(message_id, result);
        self.sent_count += 1;
    }

    /// The result of an `ack`. None for a different message.
    pub(super) fn take_sent(&mut self, message_id: &MessageId) -> Option<KeptResult> {
        let result = self.sent.take(message_id)?;
        self.sent_count = self.sent_count.saturating_sub(1);
        Some(result)
    }

    /// A refused result goes up again before the other waiting results
    pub(super) fn return_to_front(&mut self, result: KeptResult) {
        self.waiting.push_front(result);
    }

    /// After the end of a connection: the results without an `ack` wait for
    /// the next connection, in their order
    pub(super) fn return_sent(&mut self) {
        let sent: Vec<KeptResult> = self.sent.drain().collect();
        self.sent_count = 0;
        for result in sent.into_iter().rev() {
            self.waiting.push_front(result);
        }
    }

    #[cfg(test)]
    fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::Instant;

    use super::{ACTION_RESULT_LIFETIME, ActionResultQueue, MAXIMUM_SENT_ACTION_RESULTS};
    use crate::protocol::{ActionResult, ActionResultContent, MessageId};

    fn result() -> ActionResultContent {
        ActionResultContent {
            request_id: MessageId::generate(),
            result: ActionResult::Applied,
            reason: None,
        }
    }

    #[test]
    fn keeps_the_order_across_a_reconnect_and_drops_old_results() {
        let now = Instant::now();
        let mut queue = ActionResultQueue::default();
        let (first, third) = (result(), result());
        queue.push(first.clone(), now);
        queue.push(result(), now);
        queue.push(third.clone(), now + ACTION_RESULT_LIFETIME);

        let sent = queue.take_next(now).unwrap();
        assert_eq!(sent.content, first);
        queue.mark_sent(MessageId::generate(), sent);
        queue.return_sent();

        assert_eq!(queue.take_next(now).unwrap().content, first);
        // The second result is too old at this time, the third is not
        let later = now + ACTION_RESULT_LIFETIME;
        assert_eq!(queue.take_next(later).unwrap().content, third);
        assert!(queue.take_next(later).is_none());
    }

    #[test]
    fn sends_only_some_results_at_one_time() {
        let now = Instant::now();
        let mut queue = ActionResultQueue::default();
        for _ in 0..=MAXIMUM_SENT_ACTION_RESULTS {
            queue.push(result(), now);
        }
        let mut message_ids = Vec::new();
        while let Some(sent) = queue.take_next(now) {
            let message_id = MessageId::generate();
            message_ids.push(message_id.clone());
            queue.mark_sent(message_id, sent);
        }
        assert_eq!(message_ids.len(), MAXIMUM_SENT_ACTION_RESULTS);
        assert!(queue.has_waiting());

        assert!(queue.take_sent(&message_ids[0]).is_some());
        assert!(queue.take_next(now).is_some());
    }
}
