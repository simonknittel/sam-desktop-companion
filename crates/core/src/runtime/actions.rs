//! The action requests of SAM in the runtime: the queue and the call that
//! runs. The runtime applies one action at a time, in the order of the
//! arrival, because the game limits the triggers (status "rate limited").

use std::collections::VecDeque;
use std::future::pending;

use tokio::task::{JoinError, JoinHandle};

use crate::abort_on_drop::AbortOnDrop;
use crate::channel::ReceivedActionRequest;
use crate::grpc::TriggerOutcome;

/// The requests that wait for the call that runs. The relay service limits
/// the requests, thus a full queue is a defect: the runtime refuses the
/// request.
const MAXIMUM_QUEUED_ACTIONS: usize = 16;

/// The trigger call of one request. A drop stops the call.
pub(super) struct RunningCall {
    pub(super) request: ReceivedActionRequest,
    handle: AbortOnDrop<TriggerOutcome>,
}

#[derive(Default)]
pub(super) struct Actions {
    queue: VecDeque<ReceivedActionRequest>,
    running: Option<RunningCall>,
}

impl Actions {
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
        self.running = Some(RunningCall {
            request,
            handle: AbortOnDrop(handle),
        });
    }

    pub(super) fn take_running(&mut self) -> Option<RunningCall> {
        self.running.take()
    }

    /// The outcome of the call that runs
    pub(super) async fn wait_for_call(&mut self) -> Result<TriggerOutcome, JoinError> {
        match &mut self.running {
            Some(call) => (&mut call.handle.0).await,
            None => pending().await,
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::Instant;

    use super::{Actions, MAXIMUM_QUEUED_ACTIONS};
    use crate::channel::ReceivedActionRequest;
    use crate::protocol::{ActionRequestContent, CapabilityId, MessageId};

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
    fn refuses_a_request_when_the_queue_is_full() {
        let mut actions = Actions::default();
        for _ in 0..MAXIMUM_QUEUED_ACTIONS {
            assert!(actions.enqueue(request()));
        }
        assert!(!actions.enqueue(request()));
        assert!(actions.next_request().is_some());
        assert!(actions.enqueue(request()));
    }
}
