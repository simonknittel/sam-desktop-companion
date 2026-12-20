//! The live lane of the gRPC connector: the changed frames since its last
//! message, only while the relay service asks for them. The rules are in
//! "gRPC connector" of `docs/connectors.md`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use tokio::time::Instant;

use super::ObservedGrpcFrame;
use super::packed_frames::{PackedFrames, fits_compressed, packed_length, to_clock_time};
use crate::protocol::{
    BinaryUpMessage, ConnectorDefinition, GrpcFrameLimits, GrpcLiveFramesDescription,
};

/// After this time, a message counts as received also without its pong. A
/// proxy that does not forward the pong thus slows the lane, but does not stop
/// it.
const ARRIVAL_TIMEOUT: Duration = Duration::from_secs(5);

/// The live lane of one connection. Thus it is off at the start of each
/// connection, and its frames never wait for the next one.
#[derive(Default)]
pub(super) struct LiveLane {
    /// None: the lane is off
    interval: Option<Duration>,
    /// All of one call of `TelemetryStream`, the oldest first
    waiting_frames: VecDeque<ObservedGrpcFrame>,
    last_message_at: Option<Instant>,
    /// The relay service did not receive the last message yet. Only one
    /// message at a time is on its way: the buffer of the operating system
    /// would accept many old messages when the connection is slow.
    is_message_on_its_way: bool,
}

impl LiveLane {
    /// `last_frame` is the last received frame while the game runs. It goes
    /// up at the start of the lane, also when it did not change for some
    /// time: a new viewer needs a current value.
    pub(super) fn set_interval(
        &mut self,
        interval: Option<Duration>,
        last_frame: Option<&ObservedGrpcFrame>,
    ) {
        if interval.is_none() {
            self.waiting_frames.clear();
        } else if self.interval.is_none() {
            self.waiting_frames.extend(last_frame.cloned());
            self.last_message_at = None;
        }
        self.interval = interval;
    }

    /// `previous_frame` is the frame before it, also when the lane was off
    pub(super) fn push(
        &mut self,
        frame: &ObservedGrpcFrame,
        previous_frame: Option<&ObservedGrpcFrame>,
        limits: &GrpcFrameLimits,
    ) {
        if self.interval.is_none() {
            return;
        }
        // The frames of one call have the same `Arc`
        let is_same_stream =
            previous_frame.is_some_and(|previous| Arc::ptr_eq(&previous.game, &frame.game));
        if !is_same_stream {
            self.waiting_frames.clear();
        } else if previous_frame.is_some_and(|previous| previous.bytes == frame.bytes) {
            return;
        }

        self.waiting_frames.push_back(frame.clone());
        if self.waiting_frames.len() > limits.maximum_frames_per_live_message {
            self.waiting_frames.pop_front();
        }
    }

    /// Removes the waiting frames, for example when the owner turns off the
    /// upload
    pub(super) fn clear(&mut self) {
        self.waiting_frames.clear();
    }

    /// The earliest time of the next message. None while the lane is off and
    /// without a changed frame.
    pub(super) fn next_message_at(&self, now: Instant) -> Option<Instant> {
        let interval = self.interval?;
        if self.waiting_frames.is_empty() {
            return None;
        }
        let pause = if self.is_message_on_its_way {
            interval.max(ARRIVAL_TIMEOUT)
        } else {
            interval
        };
        Some(
            self.last_message_at
                .map_or(now, |last_message_at| last_message_at + pause),
        )
    }

    /// The waiting frames as one message. None when there is no message,
    /// for example when the clock of the computer has a time that SAM cannot
    /// read: the frames do not go up.
    pub(super) fn take_message(
        &mut self,
        connector: &ConnectorDefinition,
        limits: &GrpcFrameLimits,
    ) -> Option<BinaryUpMessage> {
        let mut packed_bytes = 0;
        let last_frame_without_space = self.waiting_frames.iter().rposition(|frame| {
            packed_bytes += packed_length(frame);
            !fits_compressed(packed_bytes, limits.maximum_block_bytes)
        });
        if let Some(position) = last_frame_without_space {
            self.waiting_frames.drain(..=position);
        }

        let first_frame = self.waiting_frames.front()?;
        let game = (*first_frame.game).clone();
        let mut packed = PackedFrames::new(first_frame.received_at);
        for frame in self.waiting_frames.drain(..) {
            packed.add(&frame);
        }
        let frames = packed.compress().ok()?;

        // After the compression: SAM reads the difference of the clocks from
        // the time of the upload
        let (now, sent_at) = (Instant::now(), Utc::now());
        let content = GrpcLiveFramesDescription {
            connector_id: connector.id,
            connector_version: connector.version,
            game,
            frame_count: packed.frame_count(),
            started_at: to_clock_time(packed.started_at(), now, sent_at)?,
            sent_at: to_clock_time(now, now, sent_at)?,
        };
        self.last_message_at = Some(now);
        self.is_message_on_its_way = true;
        Some(BinaryUpMessage::grpc_live_frames(content, frames))
    }

    pub(super) fn confirm_arrival(&mut self) {
        self.is_message_on_its_way = false;
    }
}

#[cfg(test)]
mod tests {
    use super::super::packed_frames::test_support::{TestGame, unpack};
    use super::*;
    use crate::protocol::{ConnectorId, SharedDefinitions};

    const INTERVAL: Duration = Duration::from_millis(250);

    /// The lane with the last received frame, like the channel
    struct TestLane {
        definitions: SharedDefinitions,
        lane: LiveLane,
        last_frame: Option<ObservedGrpcFrame>,
    }

    impl TestLane {
        fn new() -> Self {
            Self {
                definitions: SharedDefinitions::load().unwrap(),
                lane: LiveLane::default(),
                last_frame: None,
            }
        }

        fn push(&mut self, frame: ObservedGrpcFrame) {
            let previous_frame = self.last_frame.replace(frame.clone());
            self.lane.push(
                &frame,
                previous_frame.as_ref(),
                self.definitions.grpc_frame_limits(),
            );
        }

        fn set_interval(&mut self, interval: Option<Duration>) {
            self.lane.set_interval(interval, self.last_frame.as_ref());
        }

        /// The times and the bytes of the frames of the next message
        fn take(&mut self) -> Option<Vec<(u32, Vec<u8>)>> {
            let message = self.lane.take_message(
                self.definitions.connector(ConnectorId::Grpc),
                self.definitions.grpc_frame_limits(),
            )?;
            self.lane.confirm_arrival();
            Some(unpack(&message.frames))
        }
    }

    #[test]
    fn a_message_has_each_changed_frame_since_the_message_before_it() {
        let game = TestGame::new();
        let mut lane = TestLane::new();
        lane.push(game.frame(0, vec![1]));
        lane.push(game.frame(50, vec![1]));
        assert_eq!(lane.take(), None);

        // The start gives the last frame, also when it is a repeat
        lane.set_interval(Some(INTERVAL));
        assert_eq!(lane.take(), Some(vec![(0, vec![1])]));

        for (milliseconds, byte) in [(100, 1), (150, 2), (200, 2), (250, 1), (300, 3)] {
            lane.push(game.frame(milliseconds, vec![byte]));
        }
        // A change of the interval does not send the last frame again
        lane.set_interval(Some(INTERVAL * 4));
        assert_eq!(
            lane.take(),
            Some(vec![(0, vec![2]), (100, vec![1]), (150, vec![3])])
        );
        lane.push(game.frame(350, vec![3]));
        assert_eq!(lane.take(), None);

        // The frames of two calls of `TelemetryStream` have different games
        let restarted_game = TestGame::new();
        lane.push(game.frame(400, vec![4]));
        lane.push(restarted_game.frame(0, vec![4]));
        assert_eq!(lane.take(), Some(vec![(0, vec![4])]));

        lane.push(restarted_game.frame(50, vec![5]));
        lane.set_interval(None);
        lane.push(restarted_game.frame(100, vec![6]));
        assert_eq!(lane.take(), None);
    }

    #[test]
    fn the_next_message_waits_for_the_arrival_but_not_without_an_end() {
        let game = TestGame::new();
        let mut lane = TestLane::new();
        lane.set_interval(Some(INTERVAL));
        lane.push(game.frame(0, vec![1]));
        let connector = lane.definitions.connector(ConnectorId::Grpc);
        let limits = lane.definitions.grpc_frame_limits();
        lane.lane.take_message(connector, limits).unwrap();
        let sent_at = lane.lane.last_message_at.unwrap();

        lane.push(game.frame(50, vec![2]));
        let next_message_at = |lane: &TestLane| lane.lane.next_message_at(sent_at).unwrap();
        assert_eq!(next_message_at(&lane), sent_at + ARRIVAL_TIMEOUT);

        lane.lane.confirm_arrival();
        assert_eq!(next_message_at(&lane), sent_at + INTERVAL);
    }

    #[test]
    fn a_message_keeps_the_newest_frames_below_the_limits() {
        let game = TestGame::new();
        let mut lane = TestLane::new();
        let limits = lane.definitions.grpc_frame_limits().clone();
        lane.set_interval(Some(INTERVAL));
        for number in 0..80 {
            lane.push(game.frame(u64::from(number), vec![number]));
        }
        let frames = lane.take().unwrap();
        assert_eq!(frames.len(), limits.maximum_frames_per_live_message);
        assert_eq!(frames.last().unwrap().1, [79]);

        // Bytes that zstd cannot make smaller
        for number in 0..80 {
            let mut bytes = vec![number; limits.maximum_frame_bytes];
            getrandom::fill(&mut bytes[1..]).unwrap();
            lane.push(game.frame(u64::from(number), bytes));
        }
        let message = lane
            .lane
            .take_message(lane.definitions.connector(ConnectorId::Grpc), &limits)
            .unwrap();
        assert!(message.frames.len() <= limits.maximum_block_bytes);
        assert_eq!(unpack(&message.frames).last().unwrap().1[0], 79);
    }
}
