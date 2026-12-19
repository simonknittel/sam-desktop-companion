//! The messages of the protocol: the envelope and the content of each type

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

#[cfg(test)]
use super::enums::DownMessageType;
use super::enums::{
    AcknowledgementErrorCode, ActionResult, CapabilityId, ConnectorId, RelayCloseReason,
    RuntimeKind, UpMessageType,
};
use super::values::{
    ActionResultReason, ConnectionToken, FeedEntryKey, GrpcStreamId, IsoDateTime, MessageId,
    RuntimeId, RuntimeVersion,
};

/// The protocol version of the messages of this program. It is a part of
/// this program, not of the shared definitions: a newer relay service does
/// not change the messages that this program can read. Version 6 adds the
/// actions: `action_rules` in `announce`, `action_request` and
/// `action_result`. Version 7 adds `grpc_frame_block`.
pub const CHANNEL_PROTOCOL_VERSION: u32 = 7;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct HelloContent {
    pub token: ConnectionToken,
    /// The relay service refuses an id that is different from the id in the
    /// token
    pub runtime_id: RuntimeId,
    pub runtime_kind: RuntimeKind,
    pub runtime_version: RuntimeVersion,
}

/// The connectors that can read their interface now, and a summary of the
/// local access layer
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AnnounceContent {
    pub connectors: Vec<AnnouncedConnector>,
    pub local_access_layer: LocalAccessLayerSummary,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AnnouncedConnector {
    pub id: ConnectorId,
    pub version: u32,
    pub capabilities: Vec<AnnouncedCapability>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AnnouncedCapability {
    pub id: CapabilityId,
    pub version: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LocalAccessLayerSummary {
    /// The switches of the capabilities that a connector announces
    pub capability_rules: Vec<CapabilityRule>,
    /// The switches of the connectors that announce no capabilities: one
    /// switch for all capabilities of the connector in the catalog
    pub connector_rules: Vec<ConnectorRule>,
    /// Protocol 6: the switches of the action capabilities. The schema has
    /// the default `[]`, thus an empty list stays out of the message.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub action_rules: Vec<ActionRule>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CapabilityRule {
    pub capability_id: CapabilityId,
    /// The capability leaves the machine
    pub is_on: bool,
    /// Only a part leaves the machine, for example some log entry types
    pub is_filtered: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConnectorRule {
    pub connector_id: ConnectorId,
    /// The data of the connector leaves the machine
    pub is_on: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionRule {
    pub capability_id: CapabilityId,
    /// The runtime applies the requests of the capability
    pub is_on: bool,
}

impl AnnounceContent {
    /// The relay service refuses a batch of a source that the runtime did
    /// not announce with the same versions
    pub fn is_feed_source_announced(&self, source: &FeedEntriesSource) -> bool {
        self.connectors.iter().any(|connector| {
            connector.id == source.connector_id
                && connector.version == source.connector_version
                && connector.capabilities.iter().any(|capability| {
                    capability.id == source.capability_id
                        && capability.version == source.capability_version
                })
        })
    }

    /// The relay service refuses the frames of a connector that the runtime
    /// did not announce with the same version. The gRPC connector announces
    /// no capabilities: the relay service takes them from the catalog.
    pub fn is_connector_announced(&self, connector_id: ConnectorId, version: u32) -> bool {
        self.connectors
            .iter()
            .any(|connector| connector.id == connector_id && connector.version == version)
    }

    /// The capability leaves the machine (principle 2: a capability without
    /// a rule does not)
    pub fn is_capability_on(&self, capability_id: CapabilityId) -> bool {
        self.local_access_layer
            .capability_rules
            .iter()
            .any(|rule| rule.capability_id == capability_id && rule.is_on)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct HeartbeatContent {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TokenRenewalContent {
    pub token: ConnectionToken,
}

/// The capability and the connector of a batch, with their versions
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FeedEntriesSource {
    pub capability_id: CapabilityId,
    pub capability_version: u32,
    pub connector_id: ConnectorId,
    pub connector_version: u32,
}

/// One batch of `log_entries`, the only feed capability of the catalog
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FeedEntriesContent {
    #[serde(flatten)]
    pub source: FeedEntriesSource,
    pub entries: Vec<LogEntry>,
}

/// One line of `log_entries`. The relay service calculates the hash itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LogEntry {
    /// The newest type of the pattern that matches the line
    #[serde(rename = "type")]
    pub entry_type: String,
    /// The full text that the pattern matched, with the IP marker
    pub raw_line: String,
    /// The time of the observation
    pub event_at: IsoDateTime,
    /// The first line of the file has the number 1
    pub line_number: u32,
    /// From the header of the log file, for example `LIVE`: only the name
    /// of the environment folder, never a path. Null without a valid value.
    pub game_environment: Option<String>,
    /// The build number from the header of the log file, for example
    /// `13220821`. Null without a valid value.
    pub game_build: Option<String>,
}

/// The keys of the own entries that the relay service has, for a time window
/// on the time of the observation
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FeedEntryKeysRequestContent {
    pub capability_id: CapabilityId,
    /// Inclusive
    pub start: IsoDateTime,
    /// Exclusive
    pub end: IsoDateTime,
    /// The `next_page_cursor` of the previous page. None for the first page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page_cursor: Option<FeedEntryKey>,
}

/// The game of the frames of a batch (decision 17 of the concept). A value
/// is null when the connector does not know it, or when the value does not
/// pass its check.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct GameContext {
    /// The name of the environment folder, for example `LIVE`. Never a path.
    pub game_environment: Option<String>,
    /// `RequestedP4ChangeNum` of `build_manifest.id`, for example `13220821`
    pub game_build: Option<String>,
    /// `Version` of `build_manifest.id`, for example `4.10.201.48085`. The
    /// relay service selects the mapping of the fields with it.
    pub game_version: Option<String>,
}

/// The content of `grpc_frame_block` (protocol 7): the frames of the gRPC
/// connector in the order of their arrival, all of one call of
/// `TelemetryStream`. A block without frames tells that the game still sends
/// the last frame of the block before it.
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct GrpcFrameBlockContent {
    pub connector_id: ConnectorId,
    pub connector_version: u32,
    #[serde(flatten)]
    pub game: GameContext,
    pub stream_id: GrpcStreamId,
    /// The number of the first frame in its stream, from 0. For a block
    /// without frames, the number of the next frame.
    pub first_sequence: u64,
    pub frame_count: usize,
    /// The time of the first frame. For a block without frames, the time of
    /// the first repeat.
    pub started_at: IsoDateTime,
    /// The time of the last frame, also of a repeat
    pub observed_until: IsoDateTime,
    /// SAM corrects a wrong clock of the computer with it
    pub sent_at: IsoDateTime,
    /// The compressed frames. Empty without frames.
    #[serde(serialize_with = "serialize_base64")]
    pub frames: Bytes,
}

fn serialize_base64<S: Serializer>(bytes: &Bytes, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&STANDARD.encode(bytes))
}

/// Without the frames: they contain all data of the game, also the wallet
/// balance
impl std::fmt::Debug for GrpcFrameBlockContent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GrpcFrameBlockContent")
            .field("game", &self.game)
            .field("stream_id", &self.stream_id)
            .field("first_sequence", &self.first_sequence)
            .field("frame_count", &self.frame_count)
            .field("byte_length", &self.frames.len())
            .finish_non_exhaustive()
    }
}

/// The answer of the runtime to an `action_request` (protocol 6). The relay
/// service answers it with an `ack`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ActionResultContent {
    /// The `request_id` of the `action_request`
    pub request_id: MessageId,
    pub result: ActionResult,
    /// None (`null`) for `applied`
    pub reason: Option<ActionResultReason>,
}

/// Serializes as its content
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub enum UpMessageBody {
    Hello(HelloContent),
    Announce(AnnounceContent),
    Heartbeat(HeartbeatContent),
    TokenRenewal(TokenRenewalContent),
    FeedEntries(FeedEntriesContent),
    FeedEntryKeysRequest(FeedEntryKeysRequestContent),
    GrpcFrameBlock(GrpcFrameBlockContent),
    ActionResult(ActionResultContent),
}

impl UpMessageBody {
    pub fn message_type(&self) -> UpMessageType {
        match self {
            Self::Hello(_) => UpMessageType::Hello,
            Self::Announce(_) => UpMessageType::Announce,
            Self::Heartbeat(_) => UpMessageType::Heartbeat,
            Self::TokenRenewal(_) => UpMessageType::TokenRenewal,
            Self::FeedEntries(_) => UpMessageType::FeedEntries,
            Self::FeedEntryKeysRequest(_) => UpMessageType::FeedEntryKeysRequest,
            Self::GrpcFrameBlock(_) => UpMessageType::GrpcFrameBlock,
            Self::ActionResult(_) => UpMessageType::ActionResult,
        }
    }
}

/// A message from a runtime to the relay service
#[derive(Clone, Debug, PartialEq)]
pub struct UpMessage {
    pub id: MessageId,
    /// The version of the sender, the same in each message of the connection
    pub protocol_version: u32,
    pub body: UpMessageBody,
}

impl UpMessage {
    /// Wraps the content into an envelope with a new message id and the
    /// protocol version of this program
    pub fn new(body: UpMessageBody) -> Self {
        Self {
            id: MessageId::generate(),
            protocol_version: CHANNEL_PROTOCOL_VERSION,
            body,
        }
    }
}

impl Serialize for UpMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut envelope = serializer.serialize_struct("UpMessage", 4)?;
        envelope.serialize_field("type", self.body.message_type().as_str())?;
        envelope.serialize_field("id", &self.id)?;
        envelope.serialize_field("protocol_version", &self.protocol_version)?;
        envelope.serialize_field("content", &self.body)?;
        envelope.end()
    }
}

// The program only reads the messages of the relay service. The tests also
// write them.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
pub struct WelcomeContent {}

/// The content of `refusal` and of `close`
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
pub struct CloseReasonContent {
    pub reason: RelayCloseReason,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    test,
    derive(Serialize),
    serde(tag = "result", rename_all = "snake_case")
)]
pub enum AcknowledgementContent {
    Accepted {
        message_id: MessageId,
        /// For `feed_entries`: the entries that the relay service did not
        /// have before
        #[cfg_attr(test, serde(skip_serializing_if = "Option::is_none"))]
        new_entry_count: Option<u32>,
    },
    Refused {
        message_id: MessageId,
        error_code: AcknowledgementErrorCode,
    },
}

impl AcknowledgementContent {
    /// The id of the message that the relay service answers
    pub fn message_id(&self) -> &MessageId {
        match self {
            Self::Accepted { message_id, .. } | Self::Refused { message_id, .. } => message_id,
        }
    }
}

/// The answer to an accepted `feed_entry_keys_request`
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
pub struct FeedEntryKeysContent {
    /// The id of the `feed_entry_keys_request`
    pub message_id: MessageId,
    /// In ascending order
    pub keys: Vec<FeedEntryKey>,
    /// The `page_cursor` of the next page. None on the last page.
    pub next_page_cursor: Option<FeedEntryKey>,
}

/// A request to apply a game action (protocol 6). The relay service sends it
/// only while the announcement has the action rule of the capability on.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize))]
pub struct ActionRequestContent {
    /// A new id for each request. The result names it.
    pub request_id: MessageId,
    /// `game_actions`, the only action capability of the catalog
    pub capability_id: CapabilityId,
    pub capability_version: u32,
    /// A name of `game_actions` of the catalog of SAM. The parse limits only
    /// its length: a newer SAM can know more actions, and the game refuses a
    /// name that it does not know.
    pub action_name: String,
    /// None, or the hold time of a holdable action
    pub hold_milliseconds: Option<u32>,
    /// The runtime does not apply the request after this time from its
    /// arrival. A relative time: a wrong clock does not change it.
    pub time_to_live_milliseconds: u32,
}

/// Serializes as its content
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Serialize), serde(untagged))]
pub enum DownMessageBody {
    Welcome(WelcomeContent),
    /// The relay service closes the connection with the code of the reason
    /// after it
    Refusal(CloseReasonContent),
    Acknowledgement(AcknowledgementContent),
    /// The relay service sends it right before it closes the connection. A
    /// proxy can change the close code, thus the reason of this message has
    /// priority.
    Close(CloseReasonContent),
    FeedEntryKeys(FeedEntryKeysContent),
    ActionRequest(ActionRequestContent),
}

#[cfg(test)]
impl DownMessageBody {
    fn message_type(&self) -> DownMessageType {
        match self {
            Self::Welcome(_) => DownMessageType::Welcome,
            Self::Refusal(_) => DownMessageType::Refusal,
            Self::Acknowledgement(_) => DownMessageType::Acknowledgement,
            Self::Close(_) => DownMessageType::Close,
            Self::FeedEntryKeys(_) => DownMessageType::FeedEntryKeys,
            Self::ActionRequest(_) => DownMessageType::ActionRequest,
        }
    }
}

/// A message from the relay service to a runtime
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownMessage {
    pub id: MessageId,
    /// The protocol version of the relay service
    pub protocol_version: u32,
    pub body: DownMessageBody,
}

#[cfg(test)]
impl Serialize for DownMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut envelope = serializer.serialize_struct("DownMessage", 4)?;
        envelope.serialize_field("type", self.body.message_type().as_str())?;
        envelope.serialize_field("id", &self.id)?;
        envelope.serialize_field("protocol_version", &self.protocol_version)?;
        envelope.serialize_field("content", &self.body)?;
        envelope.end()
    }
}
