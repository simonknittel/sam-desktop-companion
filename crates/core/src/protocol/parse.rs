//! Reads the text of one WebSocket message of the relay service with the
//! same result as the Zod schema of `protocol.ts` (`parseDownMessage`).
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
use super::enums::{AcknowledgementErrorCode, CapabilityId, DownMessageType, RelayCloseReason};
use super::messages::{
    AcknowledgementContent, ActionRequestContent, CloseReasonContent, DownMessage, DownMessageBody,
    FeedEntryKeysContent, LiveLaneContent, WelcomeContent,
};
use super::values::{FeedEntryKey, MessageId, ValueNotValidError, utf16_length};

/// Bounds the length of the type in the envelope, which the relay service
/// reads before it knows the type
const MAXIMUM_MESSAGE_TYPE_LENGTH: usize = 64;

/// Far above the longest name of a game action (approximately 60
/// characters). The schema of the down messages has the names of SAM as an
/// enum, but this program accepts each name up to this length: a new action
/// of the game needs no new version of the program.
pub(super) const MAXIMUM_ACTION_NAME_LENGTH: usize = 128;

/// The limits of the interval of the live lane
pub(super) const MINIMUM_LIVE_INTERVAL_MILLISECONDS: u32 = 100;
pub(super) const MAXIMUM_LIVE_INTERVAL_MILLISECONDS: u32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum MessageParseError {
    #[error("the message is not JSON")]
    NotJson,
    #[error("the envelope of the message is not valid")]
    EnvelopeNotValid,
    #[error("the message type is unknown")]
    UnknownType,
    #[error("the content of the message is not valid")]
    ContentNotValid,
}

/// A field that does not match its schema
pub(super) struct FieldNotValid;

pub(super) type FieldResult<Value> = Result<Value, FieldNotValid>;

impl From<ValueNotValidError> for FieldNotValid {
    fn from(_: ValueNotValidError) -> Self {
        Self
    }
}

pub(super) fn object(value: &Value) -> FieldResult<&Map<String, Value>> {
    value.as_object().ok_or(FieldNotValid)
}

pub(super) fn field<'value>(
    object: &'value Map<String, Value>,
    key: &str,
) -> FieldResult<&'value Value> {
    object.get(key).ok_or(FieldNotValid)
}

pub(super) fn text(value: &Value) -> FieldResult<&str> {
    value.as_str().ok_or(FieldNotValid)
}

/// A text with a length in UTF-16 code units
pub(super) fn text_with_length(
    value: &Value,
    minimum: usize,
    maximum: usize,
) -> FieldResult<String> {
    let text = text(value)?;
    if (minimum..=maximum).contains(&utf16_length(text)) {
        Ok(text.to_owned())
    } else {
        Err(FieldNotValid)
    }
}

/// The value of a JSON number when it is an integer
pub(super) fn integer_value(number: &Number) -> Option<i64> {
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
pub(super) fn int32(value: &Value, minimum: u32) -> FieldResult<u32> {
    let maximum = u32::try_from(i32::MAX).map_err(|_| FieldNotValid)?;
    int32_in_range(value, minimum, maximum)
}

/// `z.int32().min(minimum).max(maximum)`
pub(super) fn int32_in_range(value: &Value, minimum: u32, maximum: u32) -> FieldResult<u32> {
    let Value::Number(number) = value else {
        return Err(FieldNotValid);
    };
    let integer = integer_value(number).ok_or(FieldNotValid)?;
    if integer < i64::from(minimum) || integer > i64::from(maximum) || integer > i64::from(i32::MAX)
    {
        return Err(FieldNotValid);
    }
    u32::try_from(integer).map_err(|_| FieldNotValid)
}

/// `.nullable()`: the key is necessary, and `null` is None
pub(super) fn nullable<Item>(
    object: &Map<String, Value>,
    key: &str,
    parse: impl Fn(&Value) -> FieldResult<Item>,
) -> FieldResult<Option<Item>> {
    match field(object, key)? {
        Value::Null => Ok(None),
        value => parse(value).map(Some),
    }
}

/// `z.literal()` of a number
pub(super) fn literal_number(value: &Value, expected: u32) -> FieldResult<u32> {
    let Value::Number(number) = value else {
        return Err(FieldNotValid);
    };
    if integer_value(number) == Some(i64::from(expected)) {
        Ok(expected)
    } else {
        Err(FieldNotValid)
    }
}

pub(super) fn array(value: &Value, minimum: usize, maximum: usize) -> FieldResult<&[Value]> {
    let items = value.as_array().ok_or(FieldNotValid)?;
    if (minimum..=maximum).contains(&items.len()) {
        Ok(items)
    } else {
        Err(FieldNotValid)
    }
}

pub(super) fn each<Item>(
    items: &[Value],
    parse_item: impl Fn(&Value) -> FieldResult<Item>,
) -> FieldResult<Vec<Item>> {
    items.iter().map(parse_item).collect()
}

pub(super) fn protocol_enum<Enum>(
    value: &Value,
    parse: fn(&str) -> Option<Enum>,
) -> FieldResult<Enum> {
    parse(text(value)?).ok_or(FieldNotValid)
}

pub(super) fn checked_text<Checked>(
    value: &Value,
    parse: fn(&str) -> Result<Checked, ValueNotValidError>,
) -> FieldResult<Checked> {
    Ok(parse(text(value)?)?)
}

/// `.optional()`: a missing key is valid, `null` is not
pub(super) fn optional<Item>(
    object: &Map<String, Value>,
    key: &str,
    parse: impl Fn(&Value) -> FieldResult<Item>,
) -> FieldResult<Option<Item>> {
    object.get(key).map(parse).transpose()
}

pub(super) struct Envelope {
    pub(super) message_type: String,
    pub(super) id: MessageId,
    pub(super) protocol_version: u32,
    content: Option<Value>,
}

pub(super) fn parse_envelope(text: &str) -> Result<Envelope, MessageParseError> {
    let value: Value = serde_json::from_str(text).map_err(|_| MessageParseError::NotJson)?;
    let Value::Object(mut envelope) = value else {
        return Err(MessageParseError::EnvelopeNotValid);
    };

    let parse_fields = |envelope: &Map<String, Value>| -> FieldResult<(String, MessageId, u32)> {
        Ok((
            text_with_length(field(envelope, "type")?, 0, MAXIMUM_MESSAGE_TYPE_LENGTH)?,
            checked_text(field(envelope, "id")?, MessageId::parse)?,
            int32(field(envelope, "protocol_version")?, 1)?,
        ))
    };
    let (message_type, id, protocol_version) =
        parse_fields(&envelope).map_err(|FieldNotValid| MessageParseError::EnvelopeNotValid)?;

    Ok(Envelope {
        message_type,
        id,
        protocol_version,
        content: envelope.remove("content"),
    })
}

impl Envelope {
    /// `z.object()` for the content
    pub(super) fn content(&self) -> FieldResult<&Map<String, Value>> {
        self.content.as_ref().ok_or(FieldNotValid).and_then(object)
    }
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
        "accepted" => {
            // The program checks the count of the new entries, but does not
            // use it
            optional(content, "new_entry_count", |value| int32(value, 0))?;
            Ok(AcknowledgementContent::Accepted { message_id })
        }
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

/// The capability is `z.literal("game_actions")`, its version is the
/// version of the catalog, and the limits of the numbers come from the
/// catalog
fn parse_action_request(
    content: &Map<String, Value>,
    definitions: &SharedDefinitions,
) -> FieldResult<ActionRequestContent> {
    let capability_id = protocol_enum(
        field(content, "capability_id")?,
        CapabilityId::from_protocol_value,
    )?;
    if capability_id != CapabilityId::GameActions {
        return Err(FieldNotValid);
    }
    let limits = definitions.game_action_limits();

    Ok(ActionRequestContent {
        request_id: checked_text(field(content, "request_id")?, MessageId::parse)?,
        capability_id,
        capability_version: literal_number(
            field(content, "capability_version")?,
            definitions.capability(capability_id).version,
        )?,
        action_name: text_with_length(
            field(content, "action_name")?,
            1,
            MAXIMUM_ACTION_NAME_LENGTH,
        )?,
        hold_milliseconds: nullable(content, "hold_milliseconds", |value| {
            int32_in_range(value, 1, limits.maximum_hold_milliseconds)
        })?,
        time_to_live_milliseconds: int32_in_range(
            field(content, "time_to_live_milliseconds")?,
            1,
            limits.time_to_live_milliseconds,
        )?,
    })
}

fn parse_live_lane(content: &Map<String, Value>) -> FieldResult<LiveLaneContent> {
    Ok(LiveLaneContent {
        interval_milliseconds: nullable(content, "interval_milliseconds", |value| {
            int32_in_range(
                value,
                MINIMUM_LIVE_INTERVAL_MILLISECONDS,
                MAXIMUM_LIVE_INTERVAL_MILLISECONDS,
            )
        })?,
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
        DownMessageType::ActionRequest => {
            DownMessageBody::ActionRequest(parse_action_request(content, definitions)?)
        }
        DownMessageType::LiveLane => DownMessageBody::LiveLane(parse_live_lane(content)?),
    })
}

/// Reads the text of one WebSocket message of the relay service
pub(crate) fn parse_down_message(
    text: &str,
    definitions: &SharedDefinitions,
) -> Result<DownMessage, MessageParseError> {
    let envelope = parse_envelope(text)?;
    let message_type = DownMessageType::from_protocol_value(&envelope.message_type)
        .ok_or(MessageParseError::UnknownType)?;
    let body = envelope
        .content()
        .and_then(|content| parse_down_body(message_type, content, definitions))
        .map_err(|FieldNotValid| MessageParseError::ContentNotValid)?;

    Ok(DownMessage {
        id: envelope.id,
        protocol_version: envelope.protocol_version,
        body,
    })
}
