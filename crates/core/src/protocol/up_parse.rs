//! Reads one WebSocket message of a runtime with the same result as the Zod
//! schemas of SAM (`parseUpMessage` and `parseBinaryUpMessage`), with the
//! rules of `parse.rs`. Only the tests need it: they check the messages of
//! the shared test data.

use serde_json::{Map, Value};

use super::binary_messages::{
    BinaryUpMessage, BinaryUpMessageHeader, GrpcFrameBlockDescription, GrpcLiveFramesDescription,
};
use super::definitions::SharedDefinitions;
use super::enums::{ActionResult, CapabilityId, ConnectorId, RuntimeKind, UpMessageType};
use super::messages::{
    ActionResultContent, ActionRule, AnnounceContent, AnnouncedCapability, AnnouncedConnector,
    CapabilityRule, ConnectorRule, FeedEntriesContent, FeedEntriesSource,
    FeedEntryKeysRequestContent, GameContext, HeartbeatContent, HelloContent,
    LocalAccessLayerSummary, LogEntry, TokenRenewalContent, UpMessage, UpMessageBody,
};
use super::parse::{
    FieldNotValid, FieldResult, MessageParseError, array, checked_text, each, field, int32,
    int32_in_range, integer_value, nullable, object, optional, parse_envelope, protocol_enum, text,
    text_with_length,
};
use super::values::{
    ActionResultReason, ConnectionToken, FeedEntryKey, GrpcStreamId, IsoDateTime, MessageId,
    RuntimeId, RuntimeVersion,
};
use crate::log_file::{HeaderField, LogFileRules, ValueCheck};

/// The limit of the header of a binary message
pub(super) const MAXIMUM_BINARY_HEADER_BYTES: usize = 4_096;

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

fn parse_connector_rule(value: &Value) -> FieldResult<ConnectorRule> {
    let rule = object(value)?;
    Ok(ConnectorRule {
        connector_id: protocol_enum(
            field(rule, "connector_id")?,
            ConnectorId::from_protocol_value,
        )?,
        is_on: boolean(field(rule, "is_on")?)?,
    })
}

/// `z.enum(ACTION_CAPABILITY_IDS)`: only `game_actions`
fn parse_action_rule(value: &Value) -> FieldResult<ActionRule> {
    let rule = object(value)?;
    let capability_id = protocol_enum(
        field(rule, "capability_id")?,
        CapabilityId::from_protocol_value,
    )?;
    if capability_id != CapabilityId::GameActions {
        return Err(FieldNotValid);
    }
    Ok(ActionRule {
        capability_id,
        is_on: boolean(field(rule, "is_on")?)?,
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
            connector_rules: each(
                array(
                    field(local_access_layer, "connector_rules")?,
                    0,
                    MAXIMUM_ANNOUNCED_CONNECTORS,
                )?,
                parse_connector_rule,
            )?,
            // `.default([])`: an announcement of protocol 5 has no rules
            action_rules: optional(local_access_layer, "action_rules", |rules| {
                each(
                    array(rules, 0, MAXIMUM_ANNOUNCED_CAPABILITIES)?,
                    parse_action_rule,
                )
            })?
            .unwrap_or_default(),
        },
    })
}

fn parse_action_result(content: &Map<String, Value>) -> FieldResult<ActionResultContent> {
    Ok(ActionResultContent {
        request_id: checked_text(field(content, "request_id")?, MessageId::parse)?,
        result: protocol_enum(field(content, "result")?, ActionResult::from_protocol_value)?,
        reason: nullable(content, "reason", |reason| {
            checked_text(reason, ActionResultReason::parse)
        })?,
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

    Ok(LogEntry {
        entry_type: entry_type.to_owned(),
        raw_line: text_with_length(
            field(entry, "raw_line")?,
            1,
            definitions.log_entries_limits().maximum_raw_line_length,
        )?,
        event_at: checked_text(field(entry, "event_at")?, IsoDateTime::parse)?,
        line_number: int32(field(entry, "line_number")?, 1)?,
        game_environment: header_value(entry, HeaderField::GameEnvironment, rules)?,
        game_build: header_value(entry, HeaderField::GameBuild, rules)?,
    })
}

/// A nullable text that passes the check
fn checked_value(
    content: &Map<String, Value>,
    name: &str,
    check: &ValueCheck,
) -> FieldResult<Option<String>> {
    match field(content, name)? {
        Value::Null => Ok(None),
        Value::String(value) if check.accepts(value) => Ok(Some(value.clone())),
        _ => Err(FieldNotValid),
    }
}

/// A nullable text with the check of the header rule of the log files
fn header_value(
    content: &Map<String, Value>,
    header_field: HeaderField,
    rules: &LogFileRules,
) -> FieldResult<Option<String>> {
    checked_value(
        content,
        header_field.as_str(),
        rules.header_rule.value_check(header_field),
    )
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
    if capability_id != CapabilityId::LogEntries {
        return Err(FieldNotValid);
    }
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
                definitions.log_entries_limits().maximum_entries_per_batch,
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
        start: checked_text(field(content, "start")?, IsoDateTime::parse)?,
        end: checked_text(field(content, "end")?, IsoDateTime::parse)?,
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
        UpMessageType::ActionResult => UpMessageBody::ActionResult(parse_action_result(content)?),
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
        .ok_or(MessageParseError::UnknownType)?;
    let body = envelope
        .content()
        .and_then(|content| parse_up_body(message_type, content, definitions, rules))
        .map_err(|FieldNotValid| MessageParseError::ContentNotValid)?;

    Ok(UpMessage {
        id: envelope.id,
        protocol_version: envelope.protocol_version,
        body,
    })
}

/// `z.int().min(0)`
fn sequence(value: &Value) -> FieldResult<u64> {
    value.as_u64().ok_or(FieldNotValid)
}

fn time(content: &Map<String, Value>, name: &str) -> FieldResult<IsoDateTime> {
    checked_text(field(content, name)?, IsoDateTime::parse)
}

/// `z.int32().min(minimum).max(maximum)`
fn frame_count(content: &Map<String, Value>, minimum: u32, maximum: usize) -> FieldResult<usize> {
    let maximum = u32::try_from(maximum).map_err(|_| FieldNotValid)?;
    let count = int32_in_range(field(content, "frame_count")?, minimum, maximum)?;
    usize::try_from(count).map_err(|_| FieldNotValid)
}

/// `grpcFrameContextSchema`
fn parse_grpc_frame_context(
    content: &Map<String, Value>,
    rules: &LogFileRules,
) -> FieldResult<(u32, GameContext)> {
    // `z.literal("grpc")`
    if field(content, "connector_id")? != ConnectorId::Grpc.as_str() {
        return Err(FieldNotValid);
    }
    let game = GameContext {
        game_environment: header_value(content, HeaderField::GameEnvironment, rules)?,
        game_build: header_value(content, HeaderField::GameBuild, rules)?,
        game_version: checked_value(
            content,
            "game_version",
            rules.header_rule.game_version_check(),
        )?,
    };
    Ok((int32(field(content, "connector_version")?, 1)?, game))
}

fn parse_binary_header(
    header: &Map<String, Value>,
    definitions: &SharedDefinitions,
    rules: &LogFileRules,
) -> FieldResult<(BinaryUpMessageHeader, usize)> {
    let limits = definitions.grpc_frame_limits();
    let content = object(field(header, "content")?)?;
    let (connector_version, game) = parse_grpc_frame_context(content, rules)?;

    match text(field(header, "type")?)? {
        "grpc_frame_block" => {
            let frame_count = frame_count(content, 0, limits.maximum_frames_per_block)?;
            let header = BinaryUpMessageHeader::GrpcFrameBlock {
                id: checked_text(field(header, "id")?, MessageId::parse)?,
                protocol_version: int32(field(header, "protocol_version")?, 1)?,
                content: GrpcFrameBlockDescription {
                    connector_id: ConnectorId::Grpc,
                    connector_version,
                    game,
                    stream_id: checked_text(field(content, "stream_id")?, GrpcStreamId::parse)?,
                    first_sequence: sequence(field(content, "first_sequence")?)?,
                    frame_count,
                    started_at: time(content, "started_at")?,
                    observed_until: time(content, "observed_until")?,
                    sent_at: time(content, "sent_at")?,
                },
            };
            Ok((header, frame_count))
        }
        "grpc_live_frames" => {
            let frame_count = frame_count(content, 1, limits.maximum_frames_per_live_message)?;
            let header = BinaryUpMessageHeader::GrpcLiveFrames {
                content: GrpcLiveFramesDescription {
                    connector_id: ConnectorId::Grpc,
                    connector_version,
                    game,
                    frame_count,
                    started_at: time(content, "started_at")?,
                    sent_at: time(content, "sent_at")?,
                },
            };
            Ok((header, frame_count))
        }
        _ => Err(FieldNotValid),
    }
}

/// Reads one binary WebSocket message of a runtime
pub(super) fn parse_binary_up_message(
    message: &[u8],
    definitions: &SharedDefinitions,
    rules: &LogFileRules,
) -> FieldResult<BinaryUpMessage> {
    let (header_length, rest) = message.split_first_chunk::<4>().ok_or(FieldNotValid)?;
    let header_length =
        usize::try_from(u32::from_le_bytes(*header_length)).map_err(|_| FieldNotValid)?;
    if header_length > MAXIMUM_BINARY_HEADER_BYTES {
        return Err(FieldNotValid);
    }
    let (header, frames) = rest.split_at_checked(header_length).ok_or(FieldNotValid)?;

    let header: Value = serde_json::from_slice(header).map_err(|_| FieldNotValid)?;
    let (header, frame_count) = parse_binary_header(object(&header)?, definitions, rules)?;
    // A message has bytes exactly when it has frames
    if frames.len() > definitions.grpc_frame_limits().maximum_block_bytes
        || frames.is_empty() != (frame_count == 0)
    {
        return Err(FieldNotValid);
    }

    Ok(BinaryUpMessage {
        header,
        frames: frames.to_vec().into(),
    })
}
