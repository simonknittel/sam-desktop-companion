//! The frames of the gRPC connector that wait for their batch, and the
//! batches that wait for their `ack` (see "The gRPC connector" of the
//! concept):
//!
//! - A batch has the frames of one game in the order of their arrival.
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

use tokio::time::Instant;

use super::ObservedGrpcFrame;
use crate::protocol::{GameContext, GrpcFrame, GrpcFrameLimits, MessageId};

/// The batches without an `ack` that the queue keeps. The relay service
/// answers each message, thus only a lost answer gets to this limit.
const MAXIMUM_SENT_BATCHES: usize = 16;

/// The frames that did not go up since the last log
#[derive(Default)]
struct DroppedFrameCounts {
    above_batch_limit: u64,
    stale: u64,
    refused: u64,
    /// At the end of the connection, or when the upload is not permitted
    not_sent: u64,
}

pub(crate) struct GrpcFrameQueue {
    maximum_frame_count: usize,
    stale_after: Duration,
    waiting: VecDeque<ObservedGrpcFrame>,
    /// The batches without an `ack`, the oldest first
    sent: VecDeque<(MessageId, Vec<ObservedGrpcFrame>)>,
    dropped: DroppedFrameCounts,
}

impl GrpcFrameQueue {
    pub(crate) fn new(limits: &GrpcFrameLimits) -> Self {
        Self {
            maximum_frame_count: limits.maximum_frames_per_batch,
            stale_after: Duration::from_millis(limits.stale_after_milliseconds),
            waiting: VecDeque::new(),
            sent: VecDeque::new(),
            dropped: DroppedFrameCounts::default(),
        }
    }

    pub(crate) fn has_waiting(&self) -> bool {
        !self.waiting.is_empty()
    }

    pub(crate) fn push(&mut self, frame: ObservedGrpcFrame) {
        self.waiting.push_back(frame);
        self.keep_newest();
    }

    fn keep_newest(&mut self) {
        while self.waiting.len() > self.maximum_frame_count {
            self.waiting.pop_front();
            self.dropped.above_batch_limit += 1;
        }
    }

    /// Takes the waiting frames of the game of the oldest frame, without the
    /// stale frames, and keeps them until the answer to the message with the
    /// returned id
    pub(crate) fn take_batch(
        &mut self,
        now: Instant,
    ) -> Option<(MessageId, GameContext, Vec<GrpcFrame>)> {
        let waiting_count = self.waiting.len();
        self.waiting
            .retain(|frame| now.saturating_duration_since(frame.received_at) <= self.stale_after);
        self.dropped.stale += (waiting_count - self.waiting.len()) as u64;
        self.log_dropped();

        let game = self.waiting.front()?.game.clone();
        let batch_length = self
            .waiting
            .iter()
            .take_while(|frame| frame.game == game)
            .count();
        let frames: Vec<ObservedGrpcFrame> = self.waiting.drain(..batch_length).collect();
        let content = frames.iter().map(|frame| frame.frame.clone()).collect();
        let message_id = MessageId::generate();
        self.sent.push_back((message_id.clone(), frames));
        if self.sent.len() > MAXIMUM_SENT_BATCHES {
            self.sent.pop_front();
        }
        Some((message_id, (*game).clone(), content))
    }

    pub(crate) fn is_sent(&self, message_id: &MessageId) -> bool {
        self.sent.iter().any(|(sent_id, _)| sent_id == message_id)
    }

    fn take_sent(&mut self, message_id: &MessageId) -> Option<Vec<ObservedGrpcFrame>> {
        let position = self
            .sent
            .iter()
            .position(|(sent_id, _)| sent_id == message_id)?;
        self.sent.remove(position).map(|(_, frames)| frames)
    }

    /// The relay service accepted the batch
    pub(crate) fn accept(&mut self, message_id: &MessageId) {
        self.take_sent(message_id);
    }

    /// The relay service refused the batch for good
    pub(crate) fn refuse(&mut self, message_id: &MessageId) {
        if let Some(frames) = self.take_sent(message_id) {
            self.dropped.refused += frames.len() as u64;
        }
    }

    /// The relay service refused the batch with a temporary error
    pub(crate) fn send_again(&mut self, message_id: &MessageId) {
        let Some(frames) = self.take_sent(message_id) else {
            return;
        };
        for frame in frames.into_iter().rev() {
            self.waiting.push_front(frame);
        }
        self.keep_newest();
    }

    /// Without a connection or without the permission of the local access
    /// layer, no frame waits
    pub(crate) fn clear(&mut self) {
        let sent_count: usize = self.sent.iter().map(|(_, frames)| frames.len()).sum();
        self.dropped.not_sent += (self.waiting.len() + sent_count) as u64;
        self.waiting.clear();
        self.sent.clear();
        self.log_dropped();
    }

    fn log_dropped(&mut self) {
        let DroppedFrameCounts {
            above_batch_limit,
            stale,
            refused,
            not_sent,
        } = std::mem::take(&mut self.dropped);
        if above_batch_limit + stale + refused + not_sent > 0 {
            tracing::warn!(
                above_batch_limit,
                stale,
                refused,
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
    use crate::protocol::{IsoDateTime, SharedDefinitions};

    fn frame(game: &Arc<GameContext>, byte: u8, received_at: Instant) -> ObservedGrpcFrame {
        ObservedGrpcFrame {
            game: Arc::clone(game),
            frame: GrpcFrame {
                observed_at: IsoDateTime::parse("2026-11-29T09:52:10.250Z").unwrap(),
                bytes: vec![byte].into(),
            },
            received_at,
        }
    }

    fn bytes_of(frames: &[GrpcFrame]) -> Vec<u8> {
        frames.iter().map(|frame| frame.bytes[0]).collect()
    }

    #[test]
    fn a_batch_has_the_newest_frames_of_one_game_and_no_stale_frame() {
        let limits = SharedDefinitions::load()
            .unwrap()
            .grpc_frame_limits()
            .clone();
        let stale_after = Duration::from_millis(limits.stale_after_milliseconds);
        let mut queue = GrpcFrameQueue::new(&limits);
        let live = Arc::new(GameContext {
            game_environment: Some("LIVE".to_owned()),
            ..GameContext::default()
        });
        let start = Instant::now();

        // More frames in one interval than one batch can have
        let frame_count = u8::try_from(limits.maximum_frames_per_batch + 2).unwrap();
        for byte in 0..frame_count {
            queue.push(frame(&live, byte, start));
        }
        let (message_id, game, frames) = queue.take_batch(start).unwrap();
        assert_eq!(game, *live);
        assert_eq!(bytes_of(&frames), (2..frame_count).collect::<Vec<_>>());

        // A refused batch goes up again before the newer frames, but not
        // after the stale time
        queue.send_again(&message_id);
        let ptu = Arc::new(GameContext {
            game_environment: Some("PTU".to_owned()),
            ..GameContext::default()
        });
        queue.push(frame(&ptu, 100, start + stale_after));
        queue.push(frame(&live, 101, start + stale_after));
        let later = start + stale_after + Duration::from_millis(1);
        let (_, game, frames) = queue.take_batch(later).unwrap();
        assert_eq!((game, bytes_of(&frames)), ((*ptu).clone(), vec![100]));
        let (_, game, frames) = queue.take_batch(later).unwrap();
        assert_eq!((game, bytes_of(&frames)), ((*live).clone(), vec![101]));
        assert!(queue.take_batch(later).is_none());
    }
}
