//! The frames of the gRPC connector that wait for their batch, and the
//! batches that wait for their `ack` (see "The gRPC connector" of the
//! concept):
//!
//! - A frame that is byte-identical to the last frame that entered the
//!   queue does not go up. The comparison starts again after a refused
//!   batch, and when the queue is cleared (see `clear()`). Thus after a gap,
//!   the current frame goes up once.
//! - A frame above `maximum_frame_bytes` does not go up: the relay service
//!   refuses a batch with such a frame.
//! - A batch has all waiting frames in the order of their arrival, with the
//!   game of the oldest frame. The queue is empty between two connections
//!   of the connector, thus all frames of a batch have the same game.
//! - The queue keeps the newest `maximum_frames_per_batch` frames. The
//!   channel sends a maximum of one batch in each interval of the relay
//!   service, thus more frames in one interval do not go up.
//! - A frame that is older than the stale time of the states does not go
//!   up, also not after a refusal: the relay service would move its time.
//! - A batch that the relay service refused with a temporary error goes
//!   back in front of the waiting frames.
//!
//! The diagnostics log gets the counts of the dropped frames, never their
//! content.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;
use tokio::time::Instant;

use super::ObservedGrpcFrame;
use crate::protocol::{GrpcFrameLimits, MessageId};

/// The frames that did not go up since the last log
#[derive(Default)]
struct DroppedFrameCounts {
    too_large: u64,
    above_batch_limit: u64,
    stale: u64,
    /// At the end of the connection, or when the upload is not permitted
    not_sent: u64,
}

pub(crate) struct GrpcFrameQueue {
    maximum_frame_count: usize,
    maximum_frame_bytes: usize,
    stale_after: Duration,
    /// The bytes of the last frame that entered the queue
    last_frame_bytes: Option<Bytes>,
    waiting: VecDeque<ObservedGrpcFrame>,
    /// In the order of the sending
    sent_batches: Vec<(MessageId, Vec<ObservedGrpcFrame>)>,
    dropped: DroppedFrameCounts,
    /// The repeated frames since the last clear, for one info line at the
    /// clear. The game repeats frames often (in the main menu 15 times each
    /// second), thus they are not in the warn line of the dropped frames.
    repeated_count: u64,
}

impl GrpcFrameQueue {
    pub(crate) fn new(limits: &GrpcFrameLimits) -> Self {
        Self {
            maximum_frame_count: limits.maximum_frames_per_batch,
            maximum_frame_bytes: limits.maximum_frame_bytes,
            stale_after: Duration::from_millis(limits.stale_after_milliseconds),
            last_frame_bytes: None,
            waiting: VecDeque::new(),
            sent_batches: Vec::new(),
            dropped: DroppedFrameCounts::default(),
            repeated_count: 0,
        }
    }

    pub(crate) fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    pub(crate) fn push(&mut self, frame: ObservedGrpcFrame) {
        let bytes = &frame.frame.bytes;
        if bytes.len() > self.maximum_frame_bytes {
            self.dropped.too_large += 1;
            return;
        }
        if self.last_frame_bytes.as_ref() == Some(bytes) {
            self.repeated_count += 1;
            return;
        }

        self.last_frame_bytes = Some(bytes.clone());
        self.waiting.push_back(frame);
        self.keep_newest();
    }

    fn keep_newest(&mut self) {
        while self.waiting.len() > self.maximum_frame_count {
            self.waiting.pop_front();
            self.dropped.above_batch_limit += 1;
        }
    }

    /// Takes all waiting frames, without the stale frames
    pub(crate) fn take_waiting(&mut self, now: Instant) -> Vec<ObservedGrpcFrame> {
        let waiting_count = self.waiting.len();
        self.waiting
            .retain(|frame| now.saturating_duration_since(frame.received_at) <= self.stale_after);
        self.dropped.stale += (waiting_count - self.waiting.len()) as u64;
        self.log_dropped();
        self.waiting.drain(..).collect()
    }

    pub(crate) fn mark_sent(&mut self, message_id: MessageId, frames: Vec<ObservedGrpcFrame>) {
        self.sent_batches.push((message_id, frames));
    }

    /// Removes the frames of an `ack`. None for a different message.
    pub(crate) fn take_sent(&mut self, message_id: &MessageId) -> Option<Vec<ObservedGrpcFrame>> {
        let position = self
            .sent_batches
            .iter()
            .position(|(sent_message_id, _)| sent_message_id == message_id)?;
        let (_, frames) = self.sent_batches.remove(position);
        Some(frames)
    }

    /// Puts the frames of a refused batch back to the front, to send them
    /// again
    pub(crate) fn return_to_front(&mut self, frames: Vec<ObservedGrpcFrame>) {
        for frame in frames.into_iter().rev() {
            self.waiting.push_front(frame);
        }
        self.keep_newest();
        self.last_frame_bytes = None;
    }

    /// Without a connection or without the permission of the local access
    /// layer, no frame waits
    pub(crate) fn clear(&mut self) {
        let sent_count: usize = self
            .sent_batches
            .iter()
            .map(|(_, frames)| frames.len())
            .sum();
        self.dropped.not_sent += (self.waiting.len() + sent_count) as u64;
        self.waiting.clear();
        self.sent_batches.clear();
        self.last_frame_bytes = None;
        self.log_dropped();
        if self.repeated_count > 0 {
            tracing::info!(
                repeated = self.repeated_count,
                "the channel left out repeated gRPC frames"
            );
            self.repeated_count = 0;
        }
    }

    fn log_dropped(&mut self) {
        let DroppedFrameCounts {
            too_large,
            above_batch_limit,
            stale,
            not_sent,
        } = std::mem::take(&mut self.dropped);
        if too_large + above_batch_limit + stale + not_sent > 0 {
            tracing::warn!(
                too_large,
                above_batch_limit,
                stale,
                not_sent,
                "the channel dropped gRPC frames"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::protocol::{GameContext, GrpcFrame, IsoDateTime, SharedDefinitions};

    fn frame(byte: u8, received_at: Instant) -> ObservedGrpcFrame {
        ObservedGrpcFrame {
            game: Arc::new(GameContext::default()),
            frame: GrpcFrame {
                observed_at: IsoDateTime::parse("2026-11-29T09:52:10.250Z").unwrap(),
                bytes: vec![byte].into(),
            },
            received_at,
        }
    }

    fn bytes_of(frames: &[ObservedGrpcFrame]) -> Vec<u8> {
        frames.iter().map(|frame| frame.frame.bytes[0]).collect()
    }

    #[test]
    fn a_batch_has_the_newest_frames_and_no_stale_frame() {
        let limits = SharedDefinitions::load()
            .unwrap()
            .grpc_frame_limits()
            .clone();
        let stale_after = Duration::from_millis(limits.stale_after_milliseconds);
        let mut queue = GrpcFrameQueue::new(&limits);
        let start = Instant::now();

        // More frames in one interval than one batch can have
        let frame_count = u8::try_from(limits.maximum_frames_per_batch + 2).unwrap();
        for byte in 0..frame_count {
            queue.push(frame(byte, start));
        }
        let frames = queue.take_waiting(start);
        assert_eq!(bytes_of(&frames), (2..frame_count).collect::<Vec<_>>());

        // A refused batch goes up again before the newer frames, but the
        // newest frames win over it
        let message_id = MessageId::generate();
        queue.mark_sent(message_id.clone(), frames);
        let refused_frames = queue.take_sent(&message_id).unwrap();
        queue.return_to_front(refused_frames);
        queue.push(frame(100, start));
        let frames = queue.take_waiting(start);
        assert_eq!(
            bytes_of(&frames),
            (3..frame_count).chain([100]).collect::<Vec<_>>()
        );

        // Not after the stale time
        queue.mark_sent(message_id.clone(), frames);
        let refused_frames = queue.take_sent(&message_id).unwrap();
        queue.return_to_front(refused_frames);
        assert!(
            queue
                .take_waiting(start + stale_after + Duration::from_millis(1))
                .is_empty()
        );
    }

    /// After a gap, the current frame goes up once, also when it is the
    /// same as the last frame before the gap
    #[test]
    fn leaves_out_the_repeats_of_the_last_frame_that_entered_the_queue() {
        let limits = SharedDefinitions::load()
            .unwrap()
            .grpc_frame_limits()
            .clone();
        let mut queue = GrpcFrameQueue::new(&limits);
        let start = Instant::now();

        for byte in [1, 1, 2, 1, 1] {
            queue.push(frame(byte, start));
        }
        let frames = queue.take_waiting(start);
        assert_eq!(bytes_of(&frames), [1, 2, 1]);
        queue.push(frame(1, start));
        assert!(!queue.has_waiting());

        // The newer frames can push a refused batch out of the queue, thus
        // the current frame goes up also after it
        let message_id = MessageId::generate();
        queue.mark_sent(message_id.clone(), frames);
        let refused_frames = queue.take_sent(&message_id).unwrap();
        queue.return_to_front(refused_frames);
        queue.push(frame(1, start));
        assert_eq!(bytes_of(&queue.take_waiting(start)), [1, 2, 1, 1]);

        // The end of a connection
        queue.clear();
        queue.push(frame(1, start));
        assert_eq!(bytes_of(&queue.take_waiting(start)), [1]);
    }
}
