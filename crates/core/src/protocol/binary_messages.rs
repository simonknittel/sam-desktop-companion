//! The binary messages from a runtime to the relay service (protocol 8):
//! the frames of the gRPC connector. The source is `binaryUpMessages.ts` of
//! SAM. A message is:
//!
//! - 4 bytes: the number of the bytes of the header (unsigned,
//!   little-endian)
//! - the header: one JSON object
//! - the compressed frames up to the end of the message (see
//!   `grpcFrameBlock.ts` of SAM)

use bytes::Bytes;
use serde::Serialize;

use super::enums::ConnectorId;
use super::messages::{CHANNEL_PROTOCOL_VERSION, GameContext};
use super::values::{GrpcStreamId, IsoDateTime, MessageId};

/// The history lane: the frames of the gRPC connector in the order of their
/// arrival, all of one call of `TelemetryStream`. A block without frames
/// tells that the game still sends the last frame of the block before it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct GrpcFrameBlockDescription {
    pub(crate) connector_id: ConnectorId,
    pub(crate) connector_version: u32,
    #[serde(flatten)]
    pub(crate) game: GameContext,
    pub(crate) stream_id: GrpcStreamId,
    /// The number of the first frame in its stream, from 0. For a block
    /// without frames, the number of the next frame.
    pub(crate) first_sequence: u64,
    pub(crate) frame_count: usize,
    /// The time of the first frame. For a block without frames, the time of
    /// the first repeat.
    pub(crate) started_at: IsoDateTime,
    /// The time of the last frame, also of a repeat
    pub(crate) observed_until: IsoDateTime,
    /// SAM corrects a wrong clock of the computer with it
    pub(crate) sent_at: IsoDateTime,
}

/// The live lane: the changed frames since the last message of the lane
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct GrpcLiveFramesDescription {
    pub(crate) connector_id: ConnectorId,
    pub(crate) connector_version: u32,
    #[serde(flatten)]
    pub(crate) game: GameContext,
    pub(crate) frame_count: usize,
    /// The time of the first frame
    pub(crate) started_at: IsoDateTime,
    /// SAM corrects a wrong clock of the computer with it
    pub(crate) sent_at: IsoDateTime,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum BinaryUpMessageHeader {
    /// The relay service answers it with an `ack`
    GrpcFrameBlock {
        id: MessageId,
        protocol_version: u32,
        content: GrpcFrameBlockDescription,
    },
    /// Without an id and a version: the relay service does not answer it
    GrpcLiveFrames { content: GrpcLiveFramesDescription },
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct BinaryUpMessage {
    pub(crate) header: BinaryUpMessageHeader,
    /// The compressed frames. Empty without frames.
    pub(crate) frames: Bytes,
}

/// Without the frames: they contain all data of the game, also the wallet
/// balance
impl std::fmt::Debug for BinaryUpMessage {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BinaryUpMessage")
            .field("header", &self.header)
            .field("byte_length", &self.frames.len())
            .finish_non_exhaustive()
    }
}

impl BinaryUpMessage {
    pub(crate) fn grpc_frame_block(
        id: MessageId,
        content: GrpcFrameBlockDescription,
        frames: Bytes,
    ) -> Self {
        Self {
            header: BinaryUpMessageHeader::GrpcFrameBlock {
                id,
                protocol_version: CHANNEL_PROTOCOL_VERSION,
                content,
            },
            frames,
        }
    }

    pub(crate) fn grpc_live_frames(content: GrpcLiveFramesDescription, frames: Bytes) -> Self {
        Self {
            header: BinaryUpMessageHeader::GrpcLiveFrames { content },
            frames,
        }
    }

    pub(crate) fn to_bytes(&self) -> Result<Vec<u8>, serde_json::Error> {
        let header = serde_json::to_vec(&self.header)?;
        // A header has less than 1,000 bytes
        let header_length = u32::try_from(header.len()).unwrap_or(u32::MAX);
        Ok([&header_length.to_le_bytes()[..], &header, &self.frames].concat())
    }
}
