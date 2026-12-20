//! The frames of one binary message, in the format of `grpcFrameBlock.ts` of
//! SAM, and their times. Both lanes of the gRPC connector use it.

use std::io;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use tokio::time::Instant;

use super::ObservedGrpcFrame;
use crate::protocol::IsoDateTime;

/// The time of the frame and the number of its bytes, before each frame
const FRAME_HEADER_BYTES: usize = 8;

/// The bytes of the frame before the compression
pub(super) fn packed_length(frame: &ObservedGrpcFrame) -> usize {
    FRAME_HEADER_BYTES + frame.bytes.len()
}

/// True when the compressed bytes are below the limit, also when the
/// compression does not make them smaller
pub(super) fn fits_compressed(packed_bytes: usize, maximum_bytes: usize) -> bool {
    zstd::zstd_safe::compress_bound(packed_bytes) <= maximum_bytes
}

/// The time of a frame on the clock of the computer. It counts back from the
/// time of the upload. Thus a correction of the clock does not change the
/// distance between two times, and SAM can correct all of them with
/// `sent_at`.
///
/// None when the clock of the computer has a year without 4 digits.
pub(super) fn to_clock_time(
    time: Instant,
    now: Instant,
    sent_at: DateTime<Utc>,
) -> Option<IsoDateTime> {
    IsoDateTime::from_date_time(sent_at - now.saturating_duration_since(time))
}

pub(super) struct PackedFrames {
    /// The times of the frames count from it
    started_at: Instant,
    frame_count: usize,
    bytes: Vec<u8>,
}

impl PackedFrames {
    pub(super) fn new(started_at: Instant) -> Self {
        Self {
            started_at,
            frame_count: 0,
            bytes: Vec::new(),
        }
    }

    pub(super) fn started_at(&self) -> Instant {
        self.started_at
    }

    pub(super) fn frame_count(&self) -> usize {
        self.frame_count
    }

    pub(super) fn byte_count(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn duration_until(&self, time: Instant) -> Duration {
        time.saturating_duration_since(self.started_at)
    }

    pub(super) fn add(&mut self, frame: &ObservedGrpcFrame) {
        // The limits of a message are far below the maximum of both numbers
        let offset_milliseconds =
            u32::try_from(self.duration_until(frame.received_at).as_millis()).unwrap_or(u32::MAX);
        let byte_count = u32::try_from(frame.bytes.len()).unwrap_or(u32::MAX);
        self.bytes
            .extend_from_slice(&offset_milliseconds.to_le_bytes());
        self.bytes.extend_from_slice(&byte_count.to_le_bytes());
        self.bytes.extend_from_slice(&frame.bytes);
        self.frame_count += 1;
    }

    /// Empty without frames
    pub(super) fn compress(&self) -> io::Result<Bytes> {
        if self.frame_count == 0 {
            return Ok(Bytes::new());
        }
        // The vector has the capacity of the uncompressed frames
        let frames = zstd::bulk::compress(&self.bytes, zstd::DEFAULT_COMPRESSION_LEVEL)?;
        Ok(frames.into_boxed_slice().into())
    }
}

#[cfg(test)]
pub(super) mod test_support {
    use std::sync::Arc;

    use super::*;
    use crate::protocol::GameContext;

    /// Above the bytes of each message of the tests
    const MAXIMUM_UNPACKED_BYTES: usize = 4_000_000;

    /// A game whose frames arrive at the given times
    pub(in crate::channel) struct TestGame {
        game: Arc<GameContext>,
        first_received_at: Instant,
    }

    impl TestGame {
        pub(in crate::channel) fn new() -> Self {
            Self {
                game: Arc::new(GameContext::default()),
                first_received_at: Instant::now(),
            }
        }

        pub(in crate::channel) fn at(&self, milliseconds: u64) -> Instant {
            self.first_received_at + Duration::from_millis(milliseconds)
        }

        pub(in crate::channel) fn frame(
            &self,
            milliseconds: u64,
            bytes: impl Into<Bytes>,
        ) -> ObservedGrpcFrame {
            ObservedGrpcFrame {
                game: Arc::clone(&self.game),
                bytes: bytes.into(),
                received_at: self.at(milliseconds),
            }
        }
    }

    /// The time of each frame after the start of the message, and its bytes
    pub(in crate::channel) fn unpack(compressed: &[u8]) -> Vec<(u32, Vec<u8>)> {
        if compressed.is_empty() {
            return Vec::new();
        }
        let packed = zstd::bulk::decompress(compressed, MAXIMUM_UNPACKED_BYTES).unwrap();
        let mut packed = packed.as_slice();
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
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde_json::Value;

    use super::test_support::{TestGame, unpack};
    use super::*;

    const BLOCK_CASES: &str =
        include_str!("../../../../shared/fixtures/grpc-frame-blocks/cases.json");

    #[test]
    fn packs_the_frames_like_the_shared_test_data() {
        let cases: Value = serde_json::from_str(BLOCK_CASES).unwrap();
        for case in cases["cases"].as_array().unwrap() {
            let description = &case["description"];
            let decode = |value: &Value| STANDARD.decode(value.as_str().unwrap()).unwrap();
            let game = TestGame::new();
            let mut packed = PackedFrames::new(game.at(0));
            for frame in case["frames"].as_array().unwrap() {
                let milliseconds = frame["offset_milliseconds"].as_u64().unwrap();
                packed.add(&game.frame(milliseconds, decode(&frame["bytes"])));
            }

            assert_eq!(packed.bytes, decode(&case["packed"]), "{description}");
            assert_eq!(
                unpack(&decode(&case["block"])),
                unpack(&packed.compress().unwrap()),
                "{description}"
            );
        }
    }
}
