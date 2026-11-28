//! Reads the text of one WebSocket message of a runtime with the same
//! result as the Zod schema of `protocol.ts` (`parseUpMessage`), with the
//! rules of `parse.rs`. Only the tests need it: they check the messages of
//! the shared test data.

use serde_json::{Map, Value};

use super::definitions::SharedDefinitions;
use super::enums::{CapabilityId, ConnectorId, RuntimeKind, UpMessageType};
use super::messages::{
    AnnounceContent, AnnouncedCapability, AnnouncedConnector, CapabilityRule, FeedEntriesContent,
    FeedEntriesSource, FeedEntryKeysRequestContent, HeartbeatContent, HelloContent,
    LocalAccessLayerSummary, LogEntry, TokenRenewalContent, UpMessage, UpMessageBody,
};
use super::parse::{
    FieldNotValid, FieldResult, MessageParseError, MessageParseProblem, array, checked_text, each,
    field, int32, integer_value, object, optional, parse_envelope, protocol_enum, text,
    text_with_length,
};
use super::values::{ConnectionToken, FeedEntryKey, IsoDateTime, RuntimeId, RuntimeVersion};
use crate::log_file::{HeaderField, LogFileRules};

/// Far above the catalog. The limits bound the work for one message.
pub(super) const MAXIMUM_ANNOUNCED_CONNECTORS: usize = 16;
pub(super) const MAXIMUM_ANNOUNCED_CAPABILITIES: usize = 64;

fn boolean(value: &Value) -> FieldResult<bool> {
    value.as_bool().ok_or(FieldNotValid)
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

fn parse_log_entry(
    value: &Value,
    definitions: &SharedDefinitions,
    rules: &LogFileRules,
) -> FieldResult<LogEntry> {
    let entry = object(value)?;
    let entry_type = text(field(entry, "type")?)?;
    if rules.oldest_type(entry_type).is_none() {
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
        game_environment: header_value(entry, HeaderField::GameEnvironment, rules)?,
        game_build: header_value(entry, HeaderField::GameBuild, rules)?,
    })
}

/// A nullable text with the check of the header rule of the log files
fn header_value(
    entry: &Map<String, Value>,
    header_field: HeaderField,
    rules: &LogFileRules,
) -> FieldResult<Option<String>> {
    match field(entry, header_field.as_str())? {
        Value::Null => Ok(None),
        Value::String(value) if rules.header_rule.value_check(header_field).accepts(value) => {
            Ok(Some(value.clone()))
        }
        _ => Err(FieldNotValid),
    }
}

/// A discriminated union on `capability_id` with one option: `log_entries`
fn parse_feed_entries(
    content: &Map<String, Value>,
    definitions: &SharedDefinitions,
    rules: &LogFileRules,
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
            |entry| parse_log_entry(entry, definitions, rules),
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
    rules: &LogFileRules,
) -> FieldResult<UpMessageBody> {
    Ok(match message_type {
        UpMessageType::Hello => UpMessageBody::Hello(parse_hello(content)?),
        UpMessageType::Announce => UpMessageBody::Announce(parse_announce(content)?),
        UpMessageType::Heartbeat => UpMessageBody::Heartbeat(HeartbeatContent {}),
        UpMessageType::TokenRenewal => UpMessageBody::TokenRenewal(TokenRenewalContent {
            token: checked_text(field(content, "token")?, ConnectionToken::parse)?,
        }),
        UpMessageType::FeedEntries => {
            UpMessageBody::FeedEntries(parse_feed_entries(content, definitions, rules)?)
        }
        UpMessageType::FeedEntryKeysRequest => {
            UpMessageBody::FeedEntryKeysRequest(parse_feed_entry_keys_request(content)?)
        }
    })
}

/// Reads the text of one WebSocket message of a runtime
pub(crate) fn parse_up_message(
    text: &str,
    definitions: &SharedDefinitions,
    rules: &LogFileRules,
) -> Result<UpMessage, MessageParseError> {
    let envelope = parse_envelope(text)?;
    let message_type = UpMessageType::from_protocol_value(&envelope.message_type)
        .ok_or_else(|| envelope.error(MessageParseProblem::UnknownType))?;
    let body = envelope
        .content()
        .and_then(|content| parse_up_body(message_type, content, definitions, rules))
        .map_err(|FieldNotValid| envelope.error(MessageParseProblem::ContentNotValid))?;

    Ok(UpMessage {
        id: envelope.id,
        protocol_version: envelope.protocol_version,
        body,
    })
}
