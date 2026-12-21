//! The protocol between a runtime and the relay service of the Remote Control
//! Program: one JSON object in each text frame of one WebSocket connection,
//! and the frames of the gRPC connector in binary frames.
//! The source is `protocol.ts` of SAM, and the documentation is
//! [Protocol](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#protocol).
//!
//! The types are written by hand, because a generator cannot read the JSON
//! Schema that Zod exports. The tests of `tests.rs` compare them with
//! the shared definitions and the shared test data.

mod binary_messages;
mod definitions;
mod enums;
mod messages;
mod parse;
#[cfg(test)]
mod tests;
mod values;

pub(crate) use binary_messages::{
    BinaryUpMessage, GrpcFrameBlockDescription, GrpcLiveFramesDescription,
};
pub use definitions::{
    ActionLimits, CapabilityDefinition, ConnectorDefinition, FeedLimits, GrpcFrameLimits,
    RelayLimits, RuntimeLimits, SharedDefinitions, SharedDefinitionsError,
};
pub use enums::{
    AcknowledgementErrorCode, ActionResult, CapabilityId, ConnectorId, RelayCloseReason,
    RuntimeKind,
};
pub(crate) use messages::{
    AcknowledgementContent, DownMessageBody, FeedEntryKeysContent, HeartbeatContent,
    LiveLaneContent, TokenRenewalContent, UpMessage, UpMessageBody,
};
pub use messages::{
    ActionRequestContent, ActionResultContent, ActionResultReason, ActionRule, AnnounceContent,
    AnnouncedCapability, AnnouncedConnector, CHANNEL_PROTOCOL_VERSION, CapabilityRule,
    ConnectorRule, FeedEntriesContent, FeedEntriesSource, FeedEntryKeysRequestContent, GameContext,
    HelloContent, LocalAccessLayerSummary, LogEntry,
};
pub(crate) use parse::parse_down_message;
pub use values::{
    CitizenId, ConnectionToken, FeedEntryKey, GrpcStreamId, IsoDateTime, MessageId, RuntimeId,
    RuntimeVersion, ValueNotValidError,
};
pub(crate) use values::{is_lowercase_hexadecimal_digit, to_iso_text, utf16_length};
