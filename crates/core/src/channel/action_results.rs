//! The results of the action requests until their `ack`. The channel keeps
//! a result also across a reconnect, and sends it again after the next
//! `welcome`, until the relay service ignores it (decision 65 of the concept
//! of SAM).

use std::time::Duration;

use tokio::time::Instant;

use super::acknowledged_queue::AcknowledgedQueue;
use crate::protocol::{ActionLimits, ActionResultContent};

/// `ACTION_RESULT_GRACE_MILLISECONDS` of `actionRequests.ts` of SAM: the
/// relay service ignores a result after the time to live of its request plus
/// this time
const ACTION_RESULT_GRACE: Duration = Duration::from_secs(2);

/// The relay service limits the action requests, thus few results wait.
/// Above the limit, the oldest result does not go up.
const MAXIMUM_KEPT_ACTION_RESULTS: usize = 100;

/// The results without an `ack` on the connection. The data lane of the
/// relay service holds 8 messages.
const MAXIMUM_SENT_ACTION_RESULTS: usize = 4;

/// A result without an `ack` after this time from its push does not go up.
/// The time to live of the request started before the push, thus the relay
/// service ignores the result after this time.
pub(super) fn action_result_lifetime(limits: &ActionLimits) -> Duration {
    Duration::from_millis(u64::from(limits.time_to_live_milliseconds)) + ACTION_RESULT_GRACE
}

#[derive(Clone, Debug)]
pub(super) struct KeptResult {
    pub(super) content: ActionResultContent,
    kept_until: Instant,
}

pub(super) type ActionResultQueue = AcknowledgedQueue<KeptResult>;

impl ActionResultQueue {
    /// False when the oldest waiting result had to go
    pub(super) fn push(&mut self, content: ActionResultContent, kept_until: Instant) -> bool {
        self.waiting.push_back(KeptResult {
            content,
            kept_until,
        });
        if self.waiting.len() + self.sent_count() > MAXIMUM_KEPT_ACTION_RESULTS {
            self.waiting.pop_front();
            return false;
        }
        true
    }

    /// The next result that can go up now. It removes the results after
    /// their lifetime.
    pub(super) fn take_next(&mut self, now: Instant) -> Option<KeptResult> {
        if self.sent_count() >= MAXIMUM_SENT_ACTION_RESULTS {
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
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{ActionResultQueue, MAXIMUM_SENT_ACTION_RESULTS};
    use crate::protocol::{ActionResult, ActionResultContent, MessageId};

    const LIFETIME: Duration = Duration::from_secs(12);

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
        queue.push(first.clone(), now + LIFETIME);
        queue.push(result(), now + LIFETIME);
        queue.push(third.clone(), now + 2 * LIFETIME);

        let sent = queue.take_next(now).unwrap();
        assert_eq!(sent.content, first);
        queue.mark_sent(MessageId::generate(), sent);
        queue.return_sent();

        assert_eq!(queue.take_next(now).unwrap().content, first);
        // The second result is too old at this time, the third is not
        let later = now + LIFETIME;
        assert_eq!(queue.take_next(later).unwrap().content, third);
        assert!(queue.take_next(later).is_none());
    }

    #[test]
    fn sends_only_some_results_at_one_time() {
        let now = Instant::now();
        let mut queue = ActionResultQueue::default();
        for _ in 0..=MAXIMUM_SENT_ACTION_RESULTS {
            queue.push(result(), now + LIFETIME);
        }
        let mut message_ids = Vec::new();
        while let Some(sent) = queue.take_next(now) {
            let message_id = MessageId::generate();
            message_ids.push(message_id.clone());
            queue.mark_sent(message_id, sent);
        }
        assert_eq!(message_ids.len(), MAXIMUM_SENT_ACTION_RESULTS);
        assert!(!queue.waiting.is_empty());

        assert!(queue.take_sent(&message_ids[0]).is_some());
        assert!(queue.take_next(now).is_some());
    }
}
