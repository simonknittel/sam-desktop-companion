//! The protocol between a runtime and the relay service of the Remote Control
//! Program: one JSON object in each text frame of one WebSocket connection.
//! The source is `protocol.ts` of SAM, and the documentation is
//! [Protocol](https://github.com/simonknittel/sam/blob/main/docs/remote-control-program/README.md#protocol).
//!
//! The types are written by hand, because a generator cannot read the JSON
//! Schema that Zod exports. The tests of `tests.rs` compare them with
//! the shared definitions and the shared test data.

mod definitions;
mod enums;
mod messages;
mod parse;
mod state_values;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod up_parse;
mod values;

pub use definitions::{
    CapabilityDefinition, ConnectorDefinition, DefinitionsError, FeedLimits, RelayLimits,
    SharedDefinitions, StateLimits,
};
pub use enums::{
    AcknowledgementErrorCode, CapabilityId, ConnectorId, DownMessageType, RelayCloseReason,
    RuntimeKind, StateCapabilityId, UpMessageType,
};
pub use messages::{
    AcknowledgementContent, AnnounceContent, AnnouncedCapability, AnnouncedConnector,
    CapabilityRule, CloseReasonContent, DownMessage, DownMessageBody, FeedEntriesContent,
    FeedEntriesSource, FeedEntryKeysContent, FeedEntryKeysRequestContent, HeartbeatContent,
    HelloContent, LocalAccessLayerSummary, LogEntry, TokenRenewalContent, UpMessage, UpMessageBody,
    WelcomeContent,
};
pub use parse::{MessageParseError, MessageParseProblem, parse_down_message};
pub use state_values::{
    CountermeasureCounts, ObservedStateValue, PlayerVitalsValue, ShipStatusValue, StatValue,
    StateValue, StateValuesContent, VehiclePower, VehicleStatus, WalletBalanceValue,
};
pub(crate) use values::utf16_length;
pub use values::{
    ConnectionToken, FeedEntryKey, IsoDateTime, MessageId, RuntimeId, RuntimeVersion,
    ValueNotValidError,
};
