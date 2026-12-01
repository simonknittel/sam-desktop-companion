//! Reads the text of one WebSocket message of a runtime with the same
//! result as the Zod schema of `protocol.ts` (`parseUpMessage`), with the
//! rules of `parse.rs`. Only the tests need it: they check the messages of
//! the shared test data.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::definitions::SharedDefinitions;
use super::enums::{CapabilityId, ConnectorId, RuntimeKind, StateCapabilityId, UpMessageType};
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
use super::state_values::{
    CountermeasureCounts, ObservedStateValue, PlayerVitalsValue, ShipStatusValue, StatValue,
    StateValue, StateValuesContent, VehiclePower, VehicleStatus, WalletBalanceValue,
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

/// `z.number()`: JSON has only finite numbers
fn number(value: &Value) -> FieldResult<f64> {
    value.as_f64().ok_or(FieldNotValid)
}

/// `z.int32()`, also in the form `1.0`, for example a raw enum value of the
/// game or a count
fn game_enum(value: &Value) -> FieldResult<i32> {
    let Value::Number(number) = value else {
        return Err(FieldNotValid);
    };
    let integer = integer_value(number).ok_or(FieldNotValid)?;
    i32::try_from(integer).map_err(|_| FieldNotValid)
}

/// `z.int()`: an integer, also in the form `1.0`. The range check of the
/// value refuses the integers above the safe integers of JavaScript.
fn integer(value: &Value) -> FieldResult<i64> {
    let Value::Number(number) = value else {
        return Err(FieldNotValid);
    };
    if let Some(integer) = number.as_i64() {
        return Ok(integer);
    }
    let float = number.as_f64().ok_or(FieldNotValid)?;
    // 2^53: the float has no fraction there
    let is_safe_integer = float.fract() == 0.0 && float.abs() < 9_007_199_254_740_992.0;
    if is_safe_integer {
        Ok(float as i64)
    } else {
        Err(FieldNotValid)
    }
}

fn parse_stat(value: &Value) -> FieldResult<StatValue> {
    let stat = object(value)?;
    Ok(StatValue {
        current: number(field(stat, "current")?)?,
        maximum: number(field(stat, "maximum")?)?,
    })
}

fn parse_player_vitals(value: &Value) -> FieldResult<PlayerVitalsValue> {
    let vitals = object(value)?;
    Ok(PlayerVitalsValue {
        health: parse_stat(field(vitals, "health")?)?,
        oxygen: parse_stat(field(vitals, "oxygen")?)?,
        hunger: parse_stat(field(vitals, "hunger")?)?,
        thirst: parse_stat(field(vitals, "thirst")?)?,
        body_temperature: number(field(vitals, "body_temperature")?)?,
        heart_rate: number(field(vitals, "heart_rate")?)?,
        gravity: number(field(vitals, "gravity")?)?,
        pressure: number(field(vitals, "pressure")?)?,
        locomotion: game_enum(field(vitals, "locomotion")?)?,
        crew_role: game_enum(field(vitals, "crew_role")?)?,
        seat_name: match field(vitals, "seat_name")? {
            Value::Null => None,
            seat_name => Some(text(seat_name)?.to_owned()),
        },
        outside_temperature: number(field(vitals, "outside_temperature")?)?,
        has_breathable_air: boolean(field(vitals, "has_breathable_air")?)?,
    })
}

fn parse_countermeasures(value: &Value) -> FieldResult<CountermeasureCounts> {
    let countermeasures = object(value)?;
    Ok(CountermeasureCounts {
        decoys: game_enum(field(countermeasures, "decoys")?)?,
        noise: game_enum(field(countermeasures, "noise")?)?,
    })
}

fn parse_power(value: &Value) -> FieldResult<VehiclePower> {
    let power = object(value)?;
    Ok(VehiclePower {
        main: boolean(field(power, "main")?)?,
        thrusters: boolean(field(power, "thrusters")?)?,
        weapons: boolean(field(power, "weapons")?)?,
        shields: boolean(field(power, "shields")?)?,
    })
}

fn parse_vehicle(value: &Value) -> FieldResult<VehicleStatus> {
    let vehicle = object(value)?;
    Ok(VehicleStatus {
        name: text(field(vehicle, "name")?)?.to_owned(),
        class_name: text(field(vehicle, "class_name")?)?.to_owned(),
        speed: number(field(vehicle, "speed")?)?,
        hydrogen_fuel: number(field(vehicle, "hydrogen_fuel")?)?,
        boost_capacity: number(field(vehicle, "boost_capacity")?)?,
        g_load: number(field(vehicle, "g_load")?)?,
        altitude_above_ground: match field(vehicle, "altitude_above_ground")? {
            Value::Null => None,
            altitude => Some(number(altitude)?),
        },
        countermeasures: match field(vehicle, "countermeasures")? {
            Value::Null => None,
            countermeasures => Some(parse_countermeasures(countermeasures)?),
        },
        power: parse_power(field(vehicle, "power")?)?,
        has_lights_on: boolean(field(vehicle, "has_lights_on")?)?,
        is_decoupled: boolean(field(vehicle, "is_decoupled")?)?,
        master_mode_lamp: game_enum(field(vehicle, "master_mode_lamp")?)?,
    })
}

fn parse_ship_status(value: &Value) -> FieldResult<ShipStatusValue> {
    Ok(ShipStatusValue {
        vehicle: match field(object(value)?, "vehicle")? {
            Value::Null => None,
            vehicle => Some(parse_vehicle(vehicle)?),
        },
    })
}

/// A discriminated union on `capability_id` with the context of the value
fn parse_observed_state_value(
    value: &Value,
    definitions: &SharedDefinitions,
    rules: &LogFileRules,
) -> FieldResult<ObservedStateValue> {
    let item = object(value)?;
    let capability_id = protocol_enum(
        field(item, "capability_id")?,
        StateCapabilityId::from_protocol_value,
    )?;

    // `z.literal()` of the current version of the capability
    let capability_version = definitions
        .capability(capability_id.capability_id())
        .version;
    let Value::Number(version) = field(item, "capability_version")? else {
        return Err(FieldNotValid);
    };
    if integer_value(version) != Some(i64::from(capability_version)) {
        return Err(FieldNotValid);
    }

    let content = field(item, "value")?;
    let state_value = match capability_id {
        StateCapabilityId::PlayerVitals => StateValue::PlayerVitals(parse_player_vitals(content)?),
        StateCapabilityId::ShipStatus => StateValue::ShipStatus(parse_ship_status(content)?),
        StateCapabilityId::WalletBalance => StateValue::WalletBalance(WalletBalanceValue {
            balance: integer(field(object(content)?, "balance")?)?,
        }),
    };
    if state_value.field_out_of_range().is_some() {
        return Err(FieldNotValid);
    }

    Ok(ObservedStateValue {
        value: state_value,
        capability_version,
        observed_at: checked_text(field(item, "observed_at")?, IsoDateTime::parse)?,
        game_environment: header_value(item, HeaderField::GameEnvironment, rules)?,
        game_build: header_value(item, HeaderField::GameBuild, rules)?,
    })
}

fn parse_state_values(
    content: &Map<String, Value>,
    definitions: &SharedDefinitions,
    rules: &LogFileRules,
) -> FieldResult<StateValuesContent> {
    let values = each(
        array(field(content, "values")?, 1, StateCapabilityId::COUNT)?,
        |value| parse_observed_state_value(value, definitions, rules),
    )?;
    let capability_ids: BTreeSet<StateCapabilityId> = values
        .iter()
        .map(|value| value.value.capability_id())
        .collect();
    if capability_ids.len() != values.len() {
        return Err(FieldNotValid);
    }

    Ok(StateValuesContent {
        connector_id: protocol_enum(
            field(content, "connector_id")?,
            ConnectorId::from_protocol_value,
        )?,
        connector_version: int32(field(content, "connector_version")?, 1)?,
        values,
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
        UpMessageType::StateValues => {
            UpMessageBody::StateValues(parse_state_values(content, definitions, rules)?)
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
