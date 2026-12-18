//! The protocol between a runtime and the relay service of the Remote Control
//! Program: one JSON object in each text frame of one WebSocket connection.
//! The source is `protocol.ts` of SAM, and the documentation is
//! [Protocol](https://github.com/simonknittel/sam/blob/main/docs/architecture/remote-control-program/README.md#protocol).
//!
//! The types are written by hand, because a generator cannot read the JSON
//! Schema that Zod exports. The tests of `tests.rs` compare them with
//! the shared definitions and the shared test data.

mod definitions;
mod enums;
mod messages;
mod parse;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod up_parse;
mod values;

pub use definitions::{
    ActionLimits, CapabilityDefinition, ConnectorDefinition, DefinitionsError, FeedLimits,
    GameActionDefinition, GrpcFrameLimits, RelayLimits, SharedDefinitions,
};
pub use enums::{
    AcknowledgementErrorCode, ActionResult, CapabilityId, ConnectorId, RelayCloseReason,
    RuntimeKind,
};
pub(crate) use messages::{
    AcknowledgementContent, DownMessageBody, FeedEntryKeysContent, GrpcFramesContent,
    HeartbeatContent, TokenRenewalContent, UpMessage, UpMessageBody,
};
pub use messages::{
    ActionRequestContent, ActionResultContent, ActionRule, AnnounceContent, AnnouncedCapability,
    AnnouncedConnector, CHANNEL_PROTOCOL_VERSION, CapabilityRule, ConnectorRule,
    FeedEntriesContent, FeedEntriesSource, FeedEntryKeysRequestContent, GameContext, GrpcFrame,
    HelloContent, LocalAccessLayerSummary, LogEntry,
};
pub(crate) use parse::parse_down_message;
pub use values::{
    ActionResultReason, ConnectionToken, FeedEntryKey, IsoDateTime, MessageId, RuntimeId,
    RuntimeVersion, ValueNotValidError,
};
pub(crate) use values::{is_lowercase_hexadecimal_digit, utf16_length};
