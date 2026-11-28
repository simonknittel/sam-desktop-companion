//! Reads the text of one WebSocket message with the same result as the Zod
//! schemas of `protocol.ts` (`parseUpMessage` and `parseDownMessage`):
//!
//! - The checks remove unknown fields and accept the message.
//! - An unknown message type, an unknown enum value, and `null` for an
//!   optional field are not valid.
//! - A nullable field (`.nullable()`) needs its key, and accepts `null`.
//! - A number is an integer when its value is an integer, also in the form
//!   `1.0` or `1e0`, as in JavaScript.
//! - The length of a text is in UTF-16 code units, as in JavaScript.
//! - A key that occurs two times in an object has its last value, as in
//!   `JSON.parse()`.

use serde_json::{Map, Number, Value};

use super::definitions::SharedDefinitions;
use super::enums::{
    AcknowledgementErrorCode, CapabilityId, ConnectorId, DownMessageType, RelayCloseReason,
    RuntimeKind, UpMessageType,
};
use super::messages::{
    AcknowledgementContent, AnnounceContent, AnnouncedCapability, AnnouncedConnector,
    CapabilityRule, CloseReasonContent, DownMessage, DownMessageBody, FeedEntriesContent,
    FeedEntriesSource, FeedEntryKeysContent, FeedEntryKeysRequestContent, HeartbeatContent,
    HelloContent, LocalAccessLayerSummary, LogEntry, TokenRenewalContent, UpMessage, UpMessageBody,
    WelcomeContent,
};
use super::values::{
    ConnectionToken, FeedEntryKey, IsoDateTime, MessageId, RuntimeId, RuntimeVersion,
    ValueNotValidError, utf16_length,
};
use crate::log_file::HeaderField;

/// Bounds the length of the type in the envelope, which the relay service
/// reads before it knows the type
const MAXIMUM_MESSAGE_TYPE_LENGTH: usize = 64;

/// Far above the catalog. The limits bound the work for one message.
const MAXIMUM_ANNOUNCED_CONNECTORS: usize = 16;
const MAXIMUM_ANNOUNCED_CAPABILITIES: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageParseProblem {
    NotJson,
    EnvelopeNotValid,
    UnknownType,
    ContentNotValid,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the message is not valid: {problem:?}")]
pub struct MessageParseError {
    pub problem: MessageParseProblem,
    /// The id of a message with a valid envelope
    pub message_id: Option<MessageId>,
    /// The protocol version of a message with a valid envelope
    pub protocol_version: Option<u32>,
}

/// A field that does not match its schema
struct FieldNotValid;

type FieldResult<Value> = Result<Value, FieldNotValid>;

impl From<ValueNotValidError> for FieldNotValid {
    fn from(_: ValueNotValidError) -> Self {
        Self
    }
}

fn object(value: &Value) -> FieldResult<&Map<String, Value>> {
    value.as_object().ok_or(FieldNotValid)
}

fn field<'value>(object: &'value Map<String, Value>, key: &str) -> FieldResult<&'value Value> {
    object.get(key).ok_or(FieldNotValid)
}

fn text(value: &Value) -> FieldResult<&str> {
    value.as_str().ok_or(FieldNotValid)
}

/// A text with a length in UTF-16 code units
fn text_with_length(value: &Value, minimum: usize, maximum: usize) -> FieldResult<String> {
    let text = text(value)?;
    if (minimum..=maximum).contains(&utf16_length(text)) {
        Ok(text.to_owned())
    } else {
        Err(FieldNotValid)
    }
}

fn boolean(value: &Value) -> FieldResult<bool> {
    value.as_bool().ok_or(FieldNotValid)
}

/// The value of a JSON number when it is an integer
fn integer_value(number: &Number) -> Option<i64> {
    if let Some(integer) = number.as_i64() {
        return Some(integer);
    }

    // A number with a fraction or an exponent, for example `1.0`, or above
    // the range of i64. JavaScript reads `1.0` as the same number as `1`.
    let float = number.as_f64()?;
    let is_integer = float.is_finite() && float.fract() == 0.0;
    let is_in_range = float >= f64::from(i32::MIN) && float <= f64::from(i32::MAX);
    // The conversion is exact: the value is an integer in the range of i32
    (is_integer && is_in_range).then_some(float as i64)
}

/// `z.int32().min(minimum)`
fn int32(value: &Value, minimum: u32) -> FieldResult<u32> {
    let Value::Number(number) = value else {
        return Err(FieldNotValid);
    };
    let integer = integer_value(number).ok_or(FieldNotValid)?;
    if integer < i64::from(minimum) || integer > i64::from(i32::MAX) {
        return Err(FieldNotValid);
    }
    u32::try_from(integer).map_err(|_| FieldNotValid)
}

fn array(value: &Value, minimum: usize, maximum: usize) -> FieldResult<&[Value]> {
    let items = value.as_array().ok_or(FieldNotValid)?;
    if (minimum..=maximum).contains(&items.len()) {
        Ok(items)
    } else {
        Err(FieldNotValid)
    }
}

fn each<Item>(
    items: &[Value],
    parse_item: impl Fn(&Value) -> FieldResult<Item>,
) -> FieldResult<Vec<Item>> {
    items.iter().map(parse_item).collect()
}

fn protocol_enum<Enum>(value: &Value, parse: fn(&str) -> Option<Enum>) -> FieldResult<Enum> {
    parse(text(value)?).ok_or(FieldNotValid)
}

fn checked_text<Checked>(
    value: &Value,
    parse: fn(&str) -> Result<Checked, ValueNotValidError>,
) -> FieldResult<Checked> {
    Ok(parse(text(value)?)?)
}

/// `.optional()`: a missing key is valid, `null` is not
fn optional<Item>(
    object: &Map<String, Value>,
    key: &str,
    parse: impl Fn(&Value) -> FieldResult<Item>,
) -> FieldResult<Option<Item>> {
    object.get(key).map(parse).transpose()
}

struct Envelope {
    message_type: String,
    id: MessageId,
    protocol_version: u32,
    content: Option<Value>,
}

fn parse_envelope(text: &str) -> Result<Envelope, MessageParseError> {
    let not_valid = |problem| MessageParseError {
        problem,
        message_id: None,
        protocol_version: None,
    };

    let value: Value =
        serde_json::from_str(text).map_err(|_| not_valid(MessageParseProblem::NotJson))?;
    let Value::Object(mut envelope) = value else {
        return Err(not_valid(MessageParseProblem::EnvelopeNotValid));
    };

    let parse_fields = |envelope: &Map<String, Value>| -> FieldResult<(String, MessageId, u32)> {
        Ok((
            text_with_length(field(envelope, "type")?, 0, MAXIMUM_MESSAGE_TYPE_LENGTH)?,
            checked_text(field(envelope, "id")?, MessageId::parse)?,
            int32(field(envelope, "protocol_version")?, 1)?,
        ))
    };
    let (message_type, id, protocol_version) = parse_fields(&envelope)
        .map_err(|FieldNotValid| not_valid(MessageParseProblem::EnvelopeNotValid))?;

    Ok(Envelope {
        message_type,
        id,
        protocol_version,
        content: envelope.remove("content"),
    })
}

impl Envelope {
    fn error(&self, problem: MessageParseProblem) -> MessageParseError {
        MessageParseError {
            problem,
            message_id: Some(self.id.clone()),
            protocol_version: Some(self.protocol_version),
        }
    }

    /// `z.object()` for the content
    fn content(&self) -> FieldResult<&Map<String, Value>> {
        self.content.as_ref().ok_or(FieldNotValid).and_then(object)
    }
}

fn parse_hello(content: &Map<String, Value>) -> FieldResult<HelloContent> {
    Ok(HelloContent {
        token: checked_text(field(content, "token")?, ConnectionToken::parse)?,
        runtime_id: checked_text(field(content, "runtime_id")?, RuntimeId::parse)?,
        runtime_kind: protocol_enum(
            field(content, "runtime_kind")?,
            RuntimeKind::from_protocol_value,
        )?,
        runtime_version: checked_text(field(content, "runtime_version")?, RuntimeVersion::parse)?,
    })
}

fn parse_announced_capability(value: &Value) -> FieldResult<AnnouncedCapability> {
    let capability = object(value)?;
    Ok(AnnouncedCapability {
        id: protocol_enum(field(capability, "id")?, CapabilityId::from_protocol_value)?,
        version: int32(field(capability, "version")?, 1)?,
    })
}

fn parse_announced_connector(value: &Value) -> FieldResult<AnnouncedConnector> {
    let connector = object(value)?;
    Ok(AnnouncedConnector {
        id: protocol_enum(field(connector, "id")?, ConnectorId::from_protocol_value)?,
        version: int32(field(connector, "version")?, 1)?,
        capabilities: each(
            array(
                field(connector, "capabilities")?,
                0,
                MAXIMUM_ANNOUNCED_CAPABILITIES,
            )?,
            parse_announced_capability,
        )?,
    })
}

fn parse_capability_rule(value: &Value) -> FieldResult<CapabilityRule> {
    let rule = object(value)?;
    Ok(CapabilityRule {
        capability_id: protocol_enum(
            field(rule, "capability_id")?,
            CapabilityId::from_protocol_value,
        )?,
        is_on: boolean(field(rule, "is_on")?)?,
        is_filtered: boolean(field(rule, "is_filtered")?)?,
    })
}

fn parse_announce(content: &Map<String, Value>) -> FieldResult<AnnounceContent> {
    let local_access_layer = object(field(content, "local_access_layer")?)?;
    Ok(AnnounceContent {
        connectors: each(
            array(
                field(content, "connectors")?,
                0,
                MAXIMUM_ANNOUNCED_CONNECTORS,
            )?,
            parse_announced_connector,
        )?,
        local_access_layer: LocalAccessLayerSummary {
            capability_rules: each(
                array(
                    field(local_access_layer, "capability_rules")?,
                    0,
                    MAXIMUM_ANNOUNCED_CAPABILITIES,
                )?,
                parse_capability_rule,
            )?,
        },
    })
}

fn parse_log_entry(value: &Value, definitions: &SharedDefinitions) -> FieldResult<LogEntry> {
    let entry = object(value)?;
    let entry_type = text(field(entry, "type")?)?;
    if !definitions.is_log_entry_type(entry_type) {
        return Err(FieldNotValid);
    }

    let capability = definitions.capability(CapabilityId::LogEntries);
    Ok(LogEntry {
        entry_type: entry_type.to_owned(),
        raw_line: text_with_length(
            field(entry, "raw_line")?,
            1,
            capability.maximum_raw_line_length,
        )?,
        event_at: checked_text(field(entry, "event_at")?, IsoDateTime::parse)?,
        line_number: int32(field(entry, "line_number")?, 1)?,
        game_environment: header_value(entry, HeaderField::GameEnvironment, definitions)?,
        game_build: header_value(entry, HeaderField::GameBuild, definitions)?,
    })
}

/// A nullable text with the check of the header rule of the log files
fn header_value(
    entry: &Map<String, Value>,
    header_field: HeaderField,
    definitions: &SharedDefinitions,
) -> FieldResult<Option<String>> {
    match field(entry, header_field.as_str())? {
        Value::Null => Ok(None),
        Value::String(value) if definitions.is_valid_header_value(header_field, value) => {
            Ok(Some(value.clone()))
        }
        _ => Err(FieldNotValid),
    }
}

/// A discriminated union on `capability_id` with one option: `log_entries`
fn parse_feed_entries(
    content: &Map<String, Value>,
    definitions: &SharedDefinitions,
) -> FieldResult<FeedEntriesContent> {
    let capability_id = protocol_enum(
        field(content, "capability_id")?,
        CapabilityId::from_protocol_value,
    )?;
    let capability = definitions.capability(capability_id);

    // `z.literal()` of the current version of the capability
    let Value::Number(capability_version) = field(content, "capability_version")? else {
        return Err(FieldNotValid);
    };
    if integer_value(capability_version) != Some(i64::from(capability.version)) {
        return Err(FieldNotValid);
    }

    Ok(FeedEntriesContent {
        source: FeedEntriesSource {
            capability_id,
            capability_version: capability.version,
            connector_id: protocol_enum(
                field(content, "connector_id")?,
                ConnectorId::from_protocol_value,
            )?,
            connector_version: int32(field(content, "connector_version")?, 1)?,
        },
        entries: each(
            array(
                field(content, "entries")?,
                1,
                capability.maximum_entries_per_batch,
            )?,
            |entry| parse_log_entry(entry, definitions),
        )?,
    })
}

fn parse_feed_entry_keys_request(
    content: &Map<String, Value>,
) -> FieldResult<FeedEntryKeysRequestContent> {
    let capability_id = protocol_enum(
        field(content, "capability_id")?,
        CapabilityId::from_protocol_value,
    )?;
    if capability_id != CapabilityId::LogEntries {
        return Err(FieldNotValid);
    }

    Ok(FeedEntryKeysRequestContent {
        capability_id,
        start: optional(content, "start", |value| {
            checked_text(value, IsoDateTime::parse)
        })?,
        end: optional(content, "end", |value| {
            checked_text(value, IsoDateTime::parse)
        })?,
        page_cursor: optional(content, "page_cursor", |value| {
            checked_text(value, FeedEntryKey::parse)
        })?,
    })
}

fn parse_up_body(
    message_type: UpMessageType,
    content: &Map<String, Value>,
    definitions: &SharedDefinitions,
) -> FieldResult<UpMessageBody> {
    Ok(match message_type {
        UpMessageType::Hello => UpMessageBody::Hello(parse_hello(content)?),
        UpMessageType::Announce => UpMessageBody::Announce(parse_announce(content)?),
        UpMessageType::Heartbeat => UpMessageBody::Heartbeat(HeartbeatContent {}),
        UpMessageType::TokenRenewal => UpMessageBody::TokenRenewal(TokenRenewalContent {
            token: checked_text(field(content, "token")?, ConnectionToken::parse)?,
        }),
        UpMessageType::FeedEntries => {
            UpMessageBody::FeedEntries(parse_feed_entries(content, definitions)?)
        }
        UpMessageType::FeedEntryKeysRequest => {
            UpMessageBody::FeedEntryKeysRequest(parse_feed_entry_keys_request(content)?)
        }
    })
}

fn parse_close_reason(content: &Map<String, Value>) -> FieldResult<CloseReasonContent> {
    Ok(CloseReasonContent {
        reason: protocol_enum(
            field(content, "reason")?,
            RelayCloseReason::from_protocol_value,
        )?,
    })
}

/// A discriminated union on `result`
fn parse_acknowledgement(content: &Map<String, Value>) -> FieldResult<AcknowledgementContent> {
    let message_id = checked_text(field(content, "message_id")?, MessageId::parse)?;
    match text(field(content, "result")?)? {
        "accepted" => Ok(AcknowledgementContent::Accepted {
            message_id,
            new_entry_count: optional(content, "new_entry_count", |value| int32(value, 0))?,
        }),
        "refused" => Ok(AcknowledgementContent::Refused {
            message_id,
            error_code: protocol_enum(
                field(content, "error_code")?,
                AcknowledgementErrorCode::from_protocol_value,
            )?,
        }),
        _ => Err(FieldNotValid),
    }
}

fn parse_feed_entry_keys(
    content: &Map<String, Value>,
    definitions: &SharedDefinitions,
) -> FieldResult<FeedEntryKeysContent> {
    let next_page_cursor = match field(content, "next_page_cursor")? {
        Value::Null => None,
        value => Some(checked_text(value, FeedEntryKey::parse)?),
    };

    Ok(FeedEntryKeysContent {
        message_id: checked_text(field(content, "message_id")?, MessageId::parse)?,
        keys: each(
            array(
                field(content, "keys")?,
                0,
                definitions.relay_limits().maximum_feed_entry_keys_per_page,
            )?,
            |key| checked_text(key, FeedEntryKey::parse),
        )?,
        next_page_cursor,
    })
}

fn parse_down_body(
    message_type: DownMessageType,
    content: &Map<String, Value>,
    definitions: &SharedDefinitions,
) -> FieldResult<DownMessageBody> {
    Ok(match message_type {
        DownMessageType::Welcome => DownMessageBody::Welcome(WelcomeContent {}),
        DownMessageType::Refusal => DownMessageBody::Refusal(parse_close_reason(content)?),
        DownMessageType::Acknowledgement => {
            DownMessageBody::Acknowledgement(parse_acknowledgement(content)?)
        }
        DownMessageType::Close => DownMessageBody::Close(parse_close_reason(content)?),
        DownMessageType::FeedEntryKeys => {
            DownMessageBody::FeedEntryKeys(parse_feed_entry_keys(content, definitions)?)
        }
    })
}

/// Reads the text of one WebSocket message of a runtime
pub fn parse_up_message(
    text: &str,
    definitions: &SharedDefinitions,
) -> Result<UpMessage, MessageParseError> {
    let envelope = parse_envelope(text)?;
    let message_type = UpMessageType::from_protocol_value(&envelope.message_type)
        .ok_or_else(|| envelope.error(MessageParseProblem::UnknownType))?;
    let body = envelope
        .content()
        .and_then(|content| parse_up_body(message_type, content, definitions))
        .map_err(|FieldNotValid| envelope.error(MessageParseProblem::ContentNotValid))?;

    Ok(UpMessage {
        id: envelope.id,
        protocol_version: envelope.protocol_version,
        body,
    })
}

/// Reads the text of one WebSocket message of the relay service
pub fn parse_down_message(
    text: &str,
    definitions: &SharedDefinitions,
) -> Result<DownMessage, MessageParseError> {
    let envelope = parse_envelope(text)?;
    let message_type = DownMessageType::from_protocol_value(&envelope.message_type)
        .ok_or_else(|| envelope.error(MessageParseProblem::UnknownType))?;
    let body = envelope
        .content()
        .and_then(|content| parse_down_body(message_type, content, definitions))
        .map_err(|FieldNotValid| envelope.error(MessageParseProblem::ContentNotValid))?;

    Ok(DownMessage {
        id: envelope.id,
        protocol_version: envelope.protocol_version,
        body,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::{MAXIMUM_ANNOUNCED_CAPABILITIES, MAXIMUM_ANNOUNCED_CONNECTORS};
    use crate::protocol::values::{MAXIMUM_RUNTIME_VERSION_LENGTH, MAXIMUM_TOKEN_LENGTH};

    const UP_MESSAGE_SCHEMA: &str =
        include_str!("../../../../shared/definitions/up-message.schema.json");

    /// The properties of the content of the message type
    fn content_properties<'schema>(schema: &'schema Value, message_type: &str) -> &'schema Value {
        let message = schema["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["properties"]["type"]["const"] == message_type)
            .unwrap();
        &message["properties"]["content"]["properties"]
    }

    /// The limits are copies of the Zod schemas of `protocol.ts`, because the
    /// shared definitions have them only in the JSON Schema
    #[test]
    fn the_limits_agree_with_the_json_schema() {
        let schema: Value = serde_json::from_str(UP_MESSAGE_SCHEMA).unwrap();

        let hello = content_properties(&schema, "hello");
        assert_eq!(hello["token"]["maxLength"], MAXIMUM_TOKEN_LENGTH);
        assert_eq!(
            hello["runtime_version"]["maxLength"],
            MAXIMUM_RUNTIME_VERSION_LENGTH
        );
        assert_eq!(
            content_properties(&schema, "token_renewal")["token"]["maxLength"],
            MAXIMUM_TOKEN_LENGTH
        );

        let announce = content_properties(&schema, "announce");
        assert_eq!(
            announce["connectors"]["maxItems"],
            MAXIMUM_ANNOUNCED_CONNECTORS
        );
        assert_eq!(
            announce["connectors"]["items"]["properties"]["capabilities"]["maxItems"],
            MAXIMUM_ANNOUNCED_CAPABILITIES
        );
        assert_eq!(
            announce["local_access_layer"]["properties"]["capability_rules"]["maxItems"],
            MAXIMUM_ANNOUNCED_CAPABILITIES
        );
    }
}
