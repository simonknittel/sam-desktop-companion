//! The frames of the gRPC connector as blocks: the open block, the blocks
//! that wait for the connection, and the block that waits for its `ack`. The
//! rules are in "gRPC connector" of `docs/connectors.md`. The format of a
//! block is in `grpcFrameBlock.ts` of SAM.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use tokio::time::Instant;

use super::ObservedGrpcFrame;
use crate::protocol::{
    ConnectorDefinition, GameContext, GrpcFrameBlockContent, GrpcFrameLimits, GrpcStreamId,
    IsoDateTime, MessageId,
};

/// The time of the frame and the number of its bytes, before each frame
const FRAME_HEADER_BYTES: usize = 8;

/// Without a connection, a game that repeats the same frame gives one block
/// in this time. The queue removes old blocks as a whole.
const MAXIMUM_BLOCK_DURATION: Duration = Duration::from_secs(60);

/// The buffer of 10 minutes has 120 blocks when the game sends 60 frames each
/// second. The limit bounds the memory when the game sends far more data.
const MAXIMUM_WAITING_BLOCK_COUNT: usize = 150;

/// The frames that did not go up since the last log
#[derive(Default)]
struct DroppedFrameCounts {
    too_large: u64,
    /// The time without a connection was longer than the buffer
    too_old: u64,
    /// The upload is not permitted any more
    not_permitted: u64,
    not_compressed: u64,
}

/// One call of `TelemetryStream`
struct Stream {
    id: GrpcStreamId,
    game: Arc<GameContext>,
    next_sequence: u64,
    /// None: the next frame goes into a block, also when it is a repeat
    last_frame_bytes: Option<Bytes>,
}

/// The block that gets the next frames. Without frames, it tells that the
/// game still sends the last frame of the block before it.
struct OpenBlock {
    first_sequence: u64,
    frame_count: usize,
    packed_frames: Vec<u8>,
    /// The times of the frames count from it
    first_received_at: Instant,
    last_received_at: Instant,
}

impl OpenBlock {
    fn new(first_sequence: u64, frame: &ObservedGrpcFrame) -> Self {
        Self {
            first_sequence,
            frame_count: 0,
            packed_frames: Vec::new(),
            first_received_at: frame.received_at,
            last_received_at: frame.received_at,
        }
    }

    fn duration_until(&self, time: Instant) -> Duration {
        time.saturating_duration_since(self.first_received_at)
    }

    /// False when the frame must start a new block
    fn has_space_for(&self, frame: &ObservedGrpcFrame, limits: &GrpcFrameLimits) -> bool {
        let packed_bytes = self.packed_frames.len() + FRAME_HEADER_BYTES + frame.bytes.len();
        let duration = self.duration_until(frame.received_at);
        let pause = frame
            .received_at
            .saturating_duration_since(self.last_received_at);

        self.frame_count < limits.maximum_frames_per_block
            && zstd::zstd_safe::compress_bound(packed_bytes) <= limits.maximum_block_bytes
            && duration < MAXIMUM_BLOCK_DURATION
            && pause <= Duration::from_millis(limits.stale_after_milliseconds)
    }

    fn add(&mut self, frame: &ObservedGrpcFrame) {
        // The limits of a block are far below the maximum of both numbers
        let offset_milliseconds =
            u32::try_from(self.duration_until(frame.received_at).as_millis()).unwrap_or(u32::MAX);
        let byte_count = u32::try_from(frame.bytes.len()).unwrap_or(u32::MAX);
        self.packed_frames
            .extend_from_slice(&offset_milliseconds.to_le_bytes());
        self.packed_frames
            .extend_from_slice(&byte_count.to_le_bytes());
        self.packed_frames.extend_from_slice(&frame.bytes);
        self.frame_count += 1;
    }
}

/// A compressed block
pub(crate) struct GrpcFrameBlock {
    stream_id: GrpcStreamId,
    game: Arc<GameContext>,
    first_sequence: u64,
    frame_count: usize,
    first_received_at: Instant,
    last_received_at: Instant,
    frames: Bytes,
}

impl GrpcFrameBlock {
    pub(crate) fn frame_count(&self) -> usize {
        self.frame_count
    }

    /// The times count back from the time of the upload. Thus a correction
    /// of the clock of the computer does not change the distance between
    /// them, and SAM can correct all of them with `sent_at`.
    ///
    /// None when the clock of the computer has a year without 4 digits.
    pub(crate) fn to_content(
        &self,
        connector: &ConnectorDefinition,
        now: Instant,
        sent_at: DateTime<Utc>,
    ) -> Option<GrpcFrameBlockContent> {
        let to_clock_time = |time: Instant| {
            IsoDateTime::from_date_time(sent_at - now.saturating_duration_since(time))
        };
        Some(GrpcFrameBlockContent {
            connector_id: connector.id,
            connector_version: connector.version,
            game: (*self.game).clone(),
            stream_id: self.stream_id.clone(),
            first_sequence: self.first_sequence,
            frame_count: self.frame_count,
            started_at: to_clock_time(self.first_received_at)?,
            observed_until: to_clock_time(self.last_received_at)?,
            sent_at: IsoDateTime::from_date_time(sent_at)?,
            frames: self.frames.clone(),
        })
    }
}

pub(crate) struct GrpcBlockQueue {
    limits: GrpcFrameLimits,
    stream: Option<Stream>,
    open_block: Option<OpenBlock>,
    /// The oldest block first
    waiting_blocks: VecDeque<GrpcFrameBlock>,
    /// Only one block at a time waits for its `ack`: SAM needs the blocks in
    /// their order, also after a refusal
    sent_block: Option<(MessageId, GrpcFrameBlock)>,
    dropped: DroppedFrameCounts,
    /// The repeated frames since the last clear, for one info line at the
    /// clear. The game repeats frames often (in the main menu 15 times each
    /// second), thus they are not in the warn line of the dropped frames.
    repeated_count: u64,
}

impl GrpcBlockQueue {
    pub(crate) fn new(limits: &GrpcFrameLimits) -> Self {
        Self {
            limits: limits.clone(),
            stream: None,
            open_block: None,
            waiting_blocks: VecDeque::new(),
            sent_block: None,
            dropped: DroppedFrameCounts::default(),
            repeated_count: 0,
        }
    }

    /// Also a block that waits for its `ack`
    pub(crate) fn has_blocks(&self) -> bool {
        self.open_block.is_some() || !self.waiting_blocks.is_empty() || self.sent_block.is_some()
    }

    pub(crate) fn push(&mut self, frame: &ObservedGrpcFrame) {
        if frame.bytes.len() > self.limits.maximum_frame_bytes {
            self.dropped.too_large += 1;
            self.skip_frame();
            return;
        }

        // The frames of one call have the same `Arc`
        let is_same_stream = self
            .stream
            .as_ref()
            .is_some_and(|stream| Arc::ptr_eq(&stream.game, &frame.game));
        let has_space = self
            .open_block
            .as_ref()
            .is_none_or(|block| block.has_space_for(frame, &self.limits));
        if !is_same_stream || !has_space {
            self.close_open_block();
            // SAM can read each block without the block before it, because
            // the queue can remove the block before it
            self.forget_last_frame();
        }
        self.remove_old_blocks(frame.received_at);
        if !is_same_stream {
            self.stream = Some(Stream {
                id: GrpcStreamId::generate(),
                game: Arc::clone(&frame.game),
                next_sequence: 0,
                last_frame_bytes: None,
            });
        }

        let is_repeat = self
            .stream
            .as_ref()
            .is_some_and(|stream| stream.last_frame_bytes.as_ref() == Some(&frame.bytes));
        if !is_repeat {
            self.end_unchanged_block(frame.received_at);
        }

        let Some(stream) = self.stream.as_mut() else {
            return;
        };
        let block = self
            .open_block
            .get_or_insert_with(|| OpenBlock::new(stream.next_sequence, frame));
        block.last_received_at = frame.received_at;
        if is_repeat {
            self.repeated_count += 1;
            return;
        }
        block.add(frame);
        stream.next_sequence += 1;
        stream.last_frame_bytes = Some(frame.bytes.clone());
    }

    /// The gap in the numbers tells SAM that a frame is missing
    fn skip_frame(&mut self) {
        self.close_open_block();
        self.forget_last_frame();
        if let Some(stream) = self.stream.as_mut() {
            stream.next_sequence += 1;
        }
    }

    /// A new frame starts a block with frames. The block without frames
    /// before it goes up only when it is as long as the interval. A shorter
    /// one tells nothing new: SAM accepts a pause of this time.
    fn end_unchanged_block(&mut self, now: Instant) {
        let Some(block) = self
            .open_block
            .as_ref()
            .filter(|block| block.frame_count == 0)
        else {
            return;
        };
        if block.duration_until(now) < self.unchanged_interval() {
            self.open_block = None;
        } else {
            self.close_open_block();
        }
    }

    fn unchanged_interval(&self) -> Duration {
        Duration::from_millis(self.limits.unchanged_interval_milliseconds)
    }

    fn forget_last_frame(&mut self) {
        if let Some(stream) = self.stream.as_mut() {
            stream.last_frame_bytes = None;
        }
    }

    /// Compresses the open block, for example when the game stopped
    pub(crate) fn close_open_block(&mut self) {
        let (Some(block), Some(stream)) = (self.open_block.take(), self.stream.as_ref()) else {
            return;
        };
        let frames = if block.frame_count == 0 {
            Bytes::new()
        } else {
            match zstd::bulk::compress(&block.packed_frames, zstd::DEFAULT_COMPRESSION_LEVEL) {
                // The vector has the capacity of the uncompressed frames
                Ok(frames) => frames.into_boxed_slice().into(),
                Err(_) => {
                    self.dropped.not_compressed += block.frame_count as u64;
                    self.forget_last_frame();
                    return;
                }
            }
        };

        self.waiting_blocks.push_back(GrpcFrameBlock {
            stream_id: stream.id.clone(),
            game: Arc::clone(&stream.game),
            first_sequence: block.first_sequence,
            frame_count: block.frame_count,
            first_received_at: block.first_received_at,
            last_received_at: block.last_received_at,
            frames,
        });
    }

    fn remove_old_blocks(&mut self, now: Instant) {
        let maximum_age = Duration::from_millis(self.limits.buffer_milliseconds);
        let mut removed_frame_count = 0;
        while let Some(block) = self.waiting_blocks.front()
            && (now.saturating_duration_since(block.first_received_at) > maximum_age
                || self.waiting_blocks.len() > MAXIMUM_WAITING_BLOCK_COUNT)
        {
            removed_frame_count += block.frame_count;
            self.waiting_blocks.pop_front();
        }

        self.dropped.too_old += removed_frame_count as u64;
        let has_later_frames = self
            .waiting_blocks
            .iter()
            .map(|block| block.frame_count)
            .chain(self.open_block.as_ref().map(|block| block.frame_count))
            .any(|frame_count| frame_count > 0);
        if removed_frame_count > 0 && !has_later_frames {
            // SAM does not get the last frame
            self.forget_last_frame();
        }
    }

    /// The earliest time of the next block. None while no block can go up.
    pub(crate) fn next_block_at(&self) -> Option<Instant> {
        if self.sent_block.is_some() {
            return None;
        }
        if let Some(block) = self.waiting_blocks.front() {
            return Some(block.first_received_at);
        }
        self.open_block.as_ref().map(|block| {
            if block.frame_count > 0 {
                block.first_received_at
            } else {
                block.first_received_at + self.unchanged_interval()
            }
        })
    }

    /// The oldest block. Closes the open block when no other block waits.
    pub(crate) fn take_next(&mut self, now: Instant) -> Option<GrpcFrameBlock> {
        self.remove_old_blocks(now);
        if self.waiting_blocks.is_empty() {
            self.close_open_block();
        }
        self.log_dropped();
        self.waiting_blocks.pop_front()
    }

    pub(crate) fn mark_sent(&mut self, message_id: MessageId, block: GrpcFrameBlock) {
        self.sent_block = Some((message_id, block));
    }

    /// Removes the block of an `ack`. None for a different message.
    pub(crate) fn take_sent(&mut self, message_id: &MessageId) -> Option<GrpcFrameBlock> {
        self.sent_block
            .take_if(|(sent_message_id, _)| sent_message_id == message_id)
            .map(|(_, block)| block)
    }

    /// Puts a refused block back, to send it again. The next frame goes into
    /// a block, also when it is a repeat: SAM reads the current values from
    /// it when it lost its memory, for example after a restart.
    pub(crate) fn return_to_front(&mut self, block: GrpcFrameBlock) {
        self.waiting_blocks.push_front(block);
        self.forget_last_frame();
    }

    /// At the end of a connection. SAM stores each frame once, thus a resend
    /// is safe.
    pub(crate) fn return_sent(&mut self) {
        if let Some((_, block)) = self.sent_block.take() {
            self.return_to_front(block);
        }
        self.forget_last_frame();
    }

    /// While the upload is not permitted, no frame waits. The next frame
    /// starts a new stream.
    pub(crate) fn clear(&mut self) {
        let waiting_count: usize = self
            .waiting_blocks
            .drain(..)
            .chain(self.sent_block.take().map(|(_, block)| block))
            .map(|block| block.frame_count)
            .sum();
        let open_count = self.open_block.take().map_or(0, |block| block.frame_count);
        self.dropped.not_permitted += (waiting_count + open_count) as u64;
        self.stream = None;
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
            too_old,
            not_permitted,
            not_compressed,
        } = std::mem::take(&mut self.dropped);
        if too_large + too_old + not_permitted + not_compressed > 0 {
            tracing::warn!(
                too_large,
                too_old,
                not_permitted,
                not_compressed,
                "the channel dropped gRPC frames"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::Value;

    use super::*;
    use crate::protocol::{ConnectorId, SharedDefinitions};

    const BLOCK_CASES: &str =
        include_str!("../../../../shared/fixtures/grpc-frame-blocks/cases.json");

    /// Above the bytes of each block of the tests
    const MAXIMUM_UNPACKED_BYTES: usize = 4_000_000;

    /// A game whose frames arrive at the given times
    struct TestGame {
        game: Arc<GameContext>,
        first_received_at: Instant,
    }

    impl TestGame {
        fn new() -> Self {
            Self {
                game: Arc::new(GameContext::default()),
                first_received_at: Instant::now(),
            }
        }

        fn at(&self, milliseconds: u64) -> Instant {
            self.first_received_at + Duration::from_millis(milliseconds)
        }

        fn frame(&self, milliseconds: u64, bytes: impl Into<Bytes>) -> ObservedGrpcFrame {
            ObservedGrpcFrame {
                game: Arc::clone(&self.game),
                bytes: bytes.into(),
                received_at: self.at(milliseconds),
            }
        }
    }

    /// The content of a block, with the time of each frame after the start of
    /// the block and its first byte
    #[derive(Debug, PartialEq)]
    struct ReadBlock {
        first_sequence: u64,
        /// After the start of the game
        started_at: u128,
        duration: u128,
        frames: Vec<(u32, u8)>,
    }

    fn unpack(mut packed: &[u8]) -> Vec<(u32, Vec<u8>)> {
        let mut frames = Vec::new();
        while !packed.is_empty() {
            let (header, rest) = packed.split_at(FRAME_HEADER_BYTES);
            let (offset, length) = header.split_at(4);
            let length = u32::from_le_bytes(length.try_into().unwrap());
            let (bytes, rest) = rest.split_at(usize::try_from(length).unwrap());
            frames.push((
                u32::from_le_bytes(offset.try_into().unwrap()),
                bytes.to_vec(),
            ));
            packed = rest;
        }
        frames
    }

    fn read(game: &TestGame, block: &GrpcFrameBlock) -> ReadBlock {
        let frames = if block.frames.is_empty() {
            Vec::new()
        } else {
            unpack(&zstd::bulk::decompress(&block.frames, MAXIMUM_UNPACKED_BYTES).unwrap())
        };
        assert_eq!(frames.len(), block.frame_count);
        ReadBlock {
            first_sequence: block.first_sequence,
            started_at: (block.first_received_at - game.first_received_at).as_millis(),
            duration: (block.last_received_at - block.first_received_at).as_millis(),
            frames: frames
                .into_iter()
                .map(|(offset, bytes)| (offset, bytes[0]))
                .collect(),
        }
    }

    fn limits() -> GrpcFrameLimits {
        SharedDefinitions::load()
            .unwrap()
            .grpc_frame_limits()
            .clone()
    }

    /// All blocks, as after a reconnect
    fn take_all(queue: &mut GrpcBlockQueue, now: Instant) -> Vec<GrpcFrameBlock> {
        std::iter::from_fn(|| queue.take_next(now)).collect()
    }

    #[test]
    fn packs_the_frames_like_the_shared_test_data() {
        let cases: Value = serde_json::from_str(BLOCK_CASES).unwrap();
        for case in cases["cases"].as_array().unwrap() {
            let decode = |value: &Value| STANDARD.decode(value.as_str().unwrap()).unwrap();
            let packed = decode(&case["packed"]);
            let game = TestGame::new();
            let mut block = OpenBlock::new(0, &game.frame(0, vec![0]));
            for frame in case["frames"].as_array().unwrap() {
                let milliseconds = frame["offset_milliseconds"].as_u64().unwrap();
                block.add(&game.frame(milliseconds, decode(&frame["bytes"])));
            }

            assert_eq!(block.packed_frames, packed, "{}", case["description"]);
            assert_eq!(
                zstd::bulk::decompress(&decode(&case["block"]), MAXIMUM_UNPACKED_BYTES).unwrap(),
                packed,
                "{}",
                case["description"]
            );
        }
    }

    /// The live upload: the new frames go up at once, and the repeats give a
    /// block without frames after the interval
    #[test]
    fn a_game_that_repeats_its_frame_gives_a_block_without_frames() {
        let limits = limits();
        let interval = limits.unchanged_interval_milliseconds;
        let game = TestGame::new();
        let mut queue = GrpcBlockQueue::new(&limits);

        for (milliseconds, byte) in [(0, 1), (50, 1), (100, 2), (150, 1), (200, 1)] {
            queue.push(&game.frame(milliseconds, vec![byte]));
        }
        assert!(queue.next_block_at().unwrap() <= game.at(0));
        let block = queue.take_next(game.at(200)).unwrap();
        assert_eq!(
            read(&game, &block),
            ReadBlock {
                first_sequence: 0,
                started_at: 0,
                duration: 200,
                frames: vec![(0, 1), (100, 2), (150, 1)],
            }
        );

        // Only one block at a time waits for its `ack`
        let message_id = MessageId::generate();
        queue.mark_sent(message_id.clone(), block);
        queue.push(&game.frame(250, vec![1]));
        assert_eq!(queue.next_block_at(), None);
        assert!(queue.take_sent(&MessageId::generate()).is_none());
        assert!(queue.take_sent(&message_id).is_some());

        assert_eq!(queue.next_block_at(), Some(game.at(250 + interval)));
        queue.push(&game.frame(250 + interval, vec![1]));
        let block = queue.take_next(game.at(250 + interval)).unwrap();
        assert_eq!(
            read(&game, &block),
            ReadBlock {
                first_sequence: 3,
                started_at: 250,
                duration: u128::from(interval),
                frames: Vec::new(),
            }
        );

        // A new frame soon after the repeats starts its own block
        queue.push(&game.frame(interval + 300, vec![1]));
        queue.push(&game.frame(interval + 350, vec![2]));
        let block = queue.take_next(game.at(interval + 350)).unwrap();
        assert_eq!(read(&game, &block).first_sequence, 3);
        assert_eq!(read(&game, &block).frames, [(0, 2)]);
        assert!(!queue.has_blocks());
    }

    /// 20 frames each second for 12 minutes without a connection
    #[test]
    fn keeps_the_frames_of_the_last_10_minutes_without_a_connection() {
        let limits = limits();
        let buffer = limits.buffer_milliseconds;
        let game = TestGame::new();
        let mut queue = GrpcBlockQueue::new(&limits);
        let end = buffer + 120_000;

        let mut sent_frame = 0_u32;
        for milliseconds in (0..end).step_by(50) {
            queue.push(&game.frame(milliseconds, sent_frame.to_be_bytes().to_vec()));
            sent_frame += 1;
        }
        let blocks = take_all(&mut queue, game.at(end));

        // No frame is missing after the first block that stayed
        let first_sequence = blocks[0].first_sequence;
        let mut expected_sequence = first_sequence;
        for block in &blocks {
            assert_eq!(block.first_sequence, expected_sequence);
            assert!(block.frame_count <= limits.maximum_frames_per_block);
            expected_sequence += block.frame_count as u64;
        }
        assert_eq!(expected_sequence, u64::from(sent_frame));
        let kept_milliseconds = end - first_sequence * 50;
        assert!(kept_milliseconds <= buffer && kept_milliseconds > buffer - 20_000);
    }

    /// The game stays in the main menu during a long time without a
    /// connection: each block has the current frame, because SAM does not
    /// get the first blocks
    #[test]
    fn each_block_of_a_long_interruption_has_the_current_frame() {
        let limits = limits();
        let game = TestGame::new();
        let mut queue = GrpcBlockQueue::new(&limits);
        let end = limits.buffer_milliseconds + 120_000;
        for milliseconds in (0..end).step_by(1_000) {
            queue.push(&game.frame(milliseconds, vec![1]));
        }

        let blocks = take_all(&mut queue, game.at(end));
        assert!(blocks[0].first_sequence > 0);
        assert!(blocks.len() <= 11);
        for block in &blocks {
            assert_eq!(read(&game, block).frames, [(0, 1)]);
        }
    }

    #[test]
    fn a_resend_has_the_same_numbers_and_goes_before_the_newer_frames() {
        let game = TestGame::new();
        let mut queue = GrpcBlockQueue::new(&limits());
        queue.push(&game.frame(0, vec![1]));
        let block = queue.take_next(game.at(0)).unwrap();
        queue.mark_sent(MessageId::generate(), block);
        queue.push(&game.frame(50, vec![2]));

        // A lost connection. The next block also has a repeated frame,
        // because SAM can have restarted.
        queue.return_sent();
        queue.push(&game.frame(100, vec![2]));
        let blocks = take_all(&mut queue, game.at(100));
        assert_eq!(blocks.len(), 2);
        assert_eq!(read(&game, &blocks[0]).first_sequence, 0);
        assert_eq!(read(&game, &blocks[0]).frames, [(0, 1)]);
        assert_eq!(read(&game, &blocks[1]).first_sequence, 1);
        assert_eq!(read(&game, &blocks[1]).frames, [(0, 2), (50, 2)]);
        assert_eq!(blocks[0].stream_id, blocks[1].stream_id);

        // After the owner turned off the upload, nothing of the time before
        // goes up, and SAM gets a new stream
        queue.push(&game.frame(150, vec![4]));
        queue.clear();
        assert!(!queue.has_blocks());
        queue.push(&game.frame(200, vec![4]));
        let block = queue.take_next(game.at(200)).unwrap();
        assert_eq!(read(&game, &block).first_sequence, 0);
        assert_ne!(block.stream_id, blocks[0].stream_id);

        // Also a new call of `TelemetryStream` is a new stream
        let restarted_game = TestGame::new();
        queue.push(&game.frame(250, vec![5]));
        queue.push(&restarted_game.frame(300, vec![5]));
        let new_blocks = take_all(&mut queue, restarted_game.at(300));
        assert_eq!(new_blocks.len(), 2);
        assert_eq!(new_blocks[0].stream_id, block.stream_id);
        assert_ne!(new_blocks[1].stream_id, block.stream_id);
        assert_eq!(read(&restarted_game, &new_blocks[1]).frames, [(0, 5)]);
    }

    /// The clock of the computer can change while a block waits
    #[test]
    fn the_times_of_a_block_count_back_from_its_upload() {
        let definitions = SharedDefinitions::load().unwrap();
        let game = TestGame::new();
        let mut queue = GrpcBlockQueue::new(definitions.grpc_frame_limits());
        queue.push(&game.frame(0, vec![1]));
        queue.push(&game.frame(250, vec![2]));

        let block = queue.take_next(game.at(60_000)).unwrap();
        let content = block
            .to_content(
                definitions.connector(ConnectorId::Grpc),
                game.at(60_000),
                "2026-11-29T09:53:10.500Z".parse().unwrap(),
            )
            .unwrap();
        let content = serde_json::to_value(content).unwrap();
        assert_eq!(content["started_at"], "2026-11-29T09:52:10.500Z");
        assert_eq!(content["observed_until"], "2026-11-29T09:52:10.750Z");
        assert_eq!(content["sent_at"], "2026-11-29T09:53:10.500Z");
    }

    /// Bytes that zstd cannot make smaller
    #[test]
    fn a_block_stays_below_the_limit_of_its_bytes() {
        let limits = limits();
        let game = TestGame::new();
        let mut queue = GrpcBlockQueue::new(&limits);
        for milliseconds in 0..200 {
            let mut bytes = vec![0; limits.maximum_frame_bytes];
            getrandom::fill(&mut bytes).unwrap();
            queue.push(&game.frame(milliseconds, bytes));
        }
        queue.push(&game.frame(200, vec![1; limits.maximum_frame_bytes + 1]));
        queue.push(&game.frame(201, vec![1]));

        let mut blocks = take_all(&mut queue, game.at(201));
        // A frame above the limit leaves a gap in the numbers
        assert_eq!(blocks.pop().unwrap().first_sequence, 201);
        assert_eq!(
            blocks
                .iter()
                .map(GrpcFrameBlock::frame_count)
                .sum::<usize>(),
            200
        );
        for block in &blocks {
            assert!(block.frames.len() <= limits.maximum_block_bytes);
        }
    }
}
