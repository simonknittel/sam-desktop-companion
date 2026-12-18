//! The action requests of SAM in the runtime: the queue, the call that runs,
//! and the last results. The runtime applies one action at a time, in the
//! order of the arrival, because the game limits the triggers (status
//! "rate limited").

use std::collections::VecDeque;
use std::future::pending;
use std::time::Duration;

use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;

use crate::channel::ReceivedActionRequest;
use crate::grpc::TriggerOutcome;
use crate::protocol::{ActionResultContent, MessageId};

/// The requests that wait for the call that runs. The relay service limits
/// the requests, thus a full queue is a defect: the runtime refuses the
/// request.
const MAXIMUM_QUEUED_ACTIONS: usize = 16;

/// The runtime keeps the results of the last requests, and sends the same
/// result again when the relay service sends a request again
const MAXIMUM_REMEMBERED_RESULTS: usize = 100;
const RESULT_MEMORY_DURATION: Duration = Duration::from_secs(2 * 60);

/// The trigger call of one request. A drop stops the call.
pub(super) struct RunningCall {
    pub(super) request: ReceivedActionRequest,
    handle: JoinHandle<TriggerOutcome>,
}

impl Drop for RunningCall {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

#[derive(Default)]
pub(super) struct Actions {
    queue: VecDeque<ReceivedActionRequest>,
    running: Option<RunningCall>,
    results: VecDeque<(ActionResultContent, Instant)>,
}

impl Actions {
    /// The result of a request that the runtime completed a short time ago
    pub(super) fn remembered_result(
        &mut self,
        request_id: &MessageId,
        now: Instant,
    ) -> Option<ActionResultContent> {
        self.results
            .retain(|(_, completed_at)| now.duration_since(*completed_at) < RESULT_MEMORY_DURATION);
        self.results
            .iter()
            .find(|(result, _)| result.request_id == *request_id)
            .map(|(result, _)| result.clone())
    }

    pub(super) fn remember(&mut self, result: ActionResultContent, now: Instant) {
        if self.results.len() >= MAXIMUM_REMEMBERED_RESULTS {
            self.results.pop_front();
        }
        self.results.push_back((result, now));
    }

    /// The request waits or runs now
    pub(super) fn has_request(&self, request_id: &MessageId) -> bool {
        self.queue
            .iter()
            .chain(self.running.as_ref().map(|call| &call.request))
            .any(|request| request.content.request_id == *request_id)
    }

    /// False when the queue is full
    pub(super) fn enqueue(&mut self, request: ReceivedActionRequest) -> bool {
        if self.queue.len() >= MAXIMUM_QUEUED_ACTIONS {
            return false;
        }
        self.queue.push_back(request);
        true
    }

    /// The next request when no call runs
    pub(super) fn next_request(&mut self) -> Option<ReceivedActionRequest> {
        if self.running.is_some() {
            return None;
        }
        self.queue.pop_front()
    }

    pub(super) fn start(
        &mut self,
        request: ReceivedActionRequest,
        handle: JoinHandle<TriggerOutcome>,
    ) {
        self.running = Some(RunningCall { request, handle });
    }

    pub(super) fn take_running(&mut self) -> Option<RunningCall> {
        self.running.take()
    }

    /// The outcome of the call that runs
    pub(super) async fn wait_for_call(&mut self) -> Result<TriggerOutcome, JoinError> {
        match &mut self.running {
            Some(call) => (&mut call.handle).await,
            None => pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::Instant;

    use super::{Actions, MAXIMUM_QUEUED_ACTIONS, RESULT_MEMORY_DURATION};
    use crate::channel::ReceivedActionRequest;
    use crate::protocol::{
        ActionRequestContent, ActionResult, ActionResultContent, CapabilityId, MessageId,
    };

    fn request() -> ReceivedActionRequest {
        ReceivedActionRequest {
            content: ActionRequestContent {
                request_id: MessageId::generate(),
                capability_id: CapabilityId::GameActions,
                capability_version: 1,
                action_name: "v_lights_on".to_owned(),
                hold_milliseconds: None,
                time_to_live_milliseconds: 10_000,
            },
            received_at: Instant::now(),
        }
    }

    #[test]
    fn remembers_the_results_for_a_short_time() {
        let now = Instant::now();
        let mut actions = Actions::default();
        let result = ActionResultContent {
            request_id: MessageId::generate(),
            result: ActionResult::Applied,
            reason: None,
        };
        actions.remember(result.clone(), now);
        assert_eq!(
            actions.remembered_result(&result.request_id, now + Duration::from_secs(1)),
            Some(result.clone())
        );
        assert_eq!(
            actions.remembered_result(&result.request_id, now + RESULT_MEMORY_DURATION),
            None
        );
    }

    #[test]
    fn refuses_a_request_when_the_queue_is_full() {
        let mut actions = Actions::default();
        for _ in 0..MAXIMUM_QUEUED_ACTIONS {
            assert!(actions.enqueue(request()));
        }
        let last = request();
        assert!(!actions.enqueue(last.clone()));
        assert!(!actions.has_request(&last.content.request_id));
        let first = actions.next_request().unwrap();
        assert!(!actions.has_request(&first.content.request_id));
    }
}
