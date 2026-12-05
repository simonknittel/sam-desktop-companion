//! The protocol against the shared test data and the shared definitions of SAM

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::Value;

use super::up_parse::{
    MAXIMUM_ANNOUNCED_CAPABILITIES, MAXIMUM_ANNOUNCED_CONNECTORS, parse_up_message,
};
use super::values::{MAXIMUM_RUNTIME_VERSION_LENGTH, MAXIMUM_TOKEN_LENGTH};
use super::{
    AcknowledgementErrorCode, CapabilityId, ConnectorId, DownMessageType, GameContext, GrpcFrame,
    GrpcFramesContent, IsoDateTime, RelayCloseReason, RuntimeKind, SharedDefinitions, UpMessage,
    UpMessageBody, UpMessageType, parse_down_message,
};
use crate::channel::CHANNEL_PROTOCOL_VERSION;
use crate::log_file::test_support::rules;
use crate::test_support::with_float_numbers;

const PROTOCOL_MESSAGE_CASES: &str =
    include_str!("../../../../shared/fixtures/protocol-messages/cases.json");
const UP_MESSAGE_SCHEMA: &str =
    include_str!("../../../../shared/definitions/up-message.schema.json");
const DOWN_MESSAGE_SCHEMA: &str =
    include_str!("../../../../shared/definitions/down-message.schema.json");
const PROTOCOL: &str = include_str!("../../../../shared/definitions/protocol.json");
const CATALOG: &str = include_str!("../../../../shared/definitions/catalog.json");
const LOG_FILE_HEADER: &str = include_str!("../../../../shared/definitions/log-file-header.json");

/// The relay service accepts these message types only from runtimes of an
/// older protocol version. This program does not send them.
const RETIRED_UP_MESSAGE_TYPES: [&str; 1] = ["state_values"];

#[derive(Deserialize)]
struct Cases {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    description: String,
    direction: String,
    valid: bool,
    message: Value,
}

#[test]
fn gives_the_validity_of_each_shared_protocol_message() {
    let definitions = SharedDefinitions::load().expect("the definitions load");
    let cases: Cases = serde_json::from_str(PROTOCOL_MESSAGE_CASES).expect("the cases are JSON");

    for case in cases.cases {
        let is_retired = RETIRED_UP_MESSAGE_TYPES
            .iter()
            .any(|message_type| case.message["type"] == *message_type);
        if case.direction == "up" && is_retired {
            continue;
        }

        let text = case.message.to_string();
        let message = match case.direction.as_str() {
            "up" => parse_up_message(&text, &definitions, &rules())
                .map(|message| serde_json::to_value(message).expect("the message serializes")),
            "down" => parse_down_message(&text, &definitions)
                .map(|message| serde_json::to_value(message).expect("the message serializes")),
            direction => panic!("unknown direction {direction}"),
        };
        assert_eq!(message.is_ok(), case.valid, "{}", case.description);

        // The serialization of a parsed message is the same message without
        // the unknown fields
        if let Ok(serialized) = message {
            let mut expected = case.message.clone();
            if let Some(content) = expected["content"].as_object_mut() {
                content.remove("unknown_field");
            }
            assert_eq!(
                with_float_numbers(serialized),
                with_float_numbers(expected),
                "{}",
                case.description
            );
        }
    }
}

/// The values of all `enum` lists and `const` values of the property in the
/// JSON Schema
fn collect_schema_values(schema: &Value, property: &str, values: &mut BTreeSet<String>) {
    match schema {
        Value::Object(object) => {
            if let Some(definition) = object
                .get("properties")
                .and_then(|properties| properties.get(property))
            {
                let enum_values = definition.get("enum").and_then(Value::as_array);
                for value in enum_values.into_iter().flatten() {
                    values.insert(value.as_str().expect("a text").to_owned());
                }
                if let Some(value) = definition.get("const").and_then(Value::as_str) {
                    values.insert(value.to_owned());
                }
            }
            for value in object.values() {
                collect_schema_values(value, property, values);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_schema_values(item, property, values);
            }
        }
        _ => {}
    }
}

fn schema_values(schema: &str, property: &str) -> BTreeSet<String> {
    let schema: Value = serde_json::from_str(schema).expect("the schema is JSON");
    let mut values = BTreeSet::new();
    collect_schema_values(&schema, property, &mut values);
    values
}

fn texts(values: impl IntoIterator<Item = &'static str>) -> BTreeSet<String> {
    values.into_iter().map(str::to_owned).collect()
}

fn json_texts(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item.as_str().expect("a text").to_owned())
        .collect()
}

/// The `const` of the property `type` of each message of the schema
fn message_types(schema: &str) -> BTreeSet<String> {
    let schema: Value = serde_json::from_str(schema).expect("the schema is JSON");
    schema["oneOf"]
        .as_array()
        .expect("a list of the messages")
        .iter()
        .map(|message| {
            message["properties"]["type"]["const"]
                .as_str()
                .expect("a message type")
                .to_owned()
        })
        .collect()
}

/// The hand-written types must change together with the definitions of SAM
#[test]
fn the_enums_agree_with_the_shared_definitions() {
    let protocol: Value = serde_json::from_str(PROTOCOL).expect("protocol.json is JSON");
    let catalog: Value = serde_json::from_str(CATALOG).expect("catalog.json is JSON");

    assert_eq!(
        texts(
            UpMessageType::ALL
                .iter()
                .map(|value| value.as_str())
                .chain(RETIRED_UP_MESSAGE_TYPES)
        ),
        message_types(UP_MESSAGE_SCHEMA),
    );
    assert_eq!(
        texts(DownMessageType::ALL.iter().map(|value| value.as_str())),
        message_types(DOWN_MESSAGE_SCHEMA),
    );

    assert_eq!(
        texts(RelayCloseReason::ALL.iter().map(|value| value.as_str())),
        protocol["close_reasons"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|entry| entry["reason"].as_str().expect("a text").to_owned())
            .collect(),
    );
    assert_eq!(
        texts(RelayCloseReason::ALL.iter().map(|value| value.as_str())),
        schema_values(DOWN_MESSAGE_SCHEMA, "reason"),
    );
    assert_eq!(
        texts(
            AcknowledgementErrorCode::ALL
                .iter()
                .map(|value| value.as_str())
        ),
        schema_values(DOWN_MESSAGE_SCHEMA, "error_code"),
    );
    assert_eq!(
        texts(RuntimeKind::ALL.iter().map(|value| value.as_str())),
        json_texts(&catalog["runtime_kinds"]),
    );
    assert_eq!(
        texts(ConnectorId::ALL.iter().map(|value| value.as_str())),
        schema_values(UP_MESSAGE_SCHEMA, "connector_id"),
    );
    // The schema also has the deprecated capabilities, which a runtime of an
    // older release announces
    let capability_ids = texts(CapabilityId::ALL.iter().map(|value| value.as_str()));
    assert_eq!(
        capability_ids,
        catalog["capabilities"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|capability| capability["id"].as_str().expect("a text").to_owned())
            .collect(),
    );
    assert!(capability_ids.is_subset(&schema_values(UP_MESSAGE_SCHEMA, "capability_id")));

    // The parser of the tests takes the log entry types from the patterns
    let pattern_types: BTreeSet<String> = rules()
        .entry_types()
        .map(|(entry_type, _)| entry_type.to_owned())
        .collect();
    let schema: Value = serde_json::from_str(UP_MESSAGE_SCHEMA).expect("the schema is JSON");
    let mut schema_types = BTreeSet::new();
    collect_schema_values(
        &schema["oneOf"][4]["properties"]["content"]["oneOf"][0]["properties"]["entries"]["items"],
        "type",
        &mut schema_types,
    );
    assert!(!schema_types.is_empty());
    assert_eq!(pattern_types, schema_types);
}

/// The check of a nullable text in the schema
fn assert_value_check(property: &Value, check: &Value, name: &str) {
    let options = &property["anyOf"];
    assert_eq!(
        options[0]["maxLength"], check["maximum_value_length"],
        "{name}"
    );
    assert_eq!(options[0]["pattern"], check["value_source"], "{name}");
    assert_eq!(options[1]["type"], "null", "{name}");
}

/// The parser of the tests checks the game values of a log entry and of a
/// frame batch with the checks of the header rule of the log files
#[test]
fn the_check_of_the_header_values_agrees_with_the_schema() {
    let header: Value = serde_json::from_str(LOG_FILE_HEADER).expect("the header rule is JSON");
    let schema: Value = serde_json::from_str(UP_MESSAGE_SCHEMA).expect("the schema is JSON");
    let entry =
        &schema["oneOf"][4]["properties"]["content"]["oneOf"][0]["properties"]["entries"]["items"];
    let frame_batch = content_properties(&schema, "grpc_frames");
    let fields = header["fields"].as_array().expect("a list");
    assert_eq!(fields.len(), 2);

    for field in fields {
        let name = field["field"].as_str().expect("a text");
        assert_value_check(&entry["properties"][name], field, name);
        assert_value_check(&frame_batch[name], field, name);
        assert!(
            entry["required"]
                .as_array()
                .expect("a list")
                .contains(&Value::from(name)),
            "{name}"
        );
    }
    assert_value_check(
        &frame_batch["game_version"],
        &header["game_version"],
        "game_version",
    );
}

#[test]
fn the_relay_service_accepts_the_protocol_version_of_the_channel() {
    let protocol: Value = serde_json::from_str(PROTOCOL).expect("protocol.json is JSON");

    let accepted_versions = protocol["minimum_protocol_version"]
        .as_u64()
        .expect("a minimum version")
        ..=protocol["protocol_version"].as_u64().expect("a version");
    assert!(accepted_versions.contains(&u64::from(CHANNEL_PROTOCOL_VERSION)));
}

/// The properties of the content of the message type
fn content_properties<'schema>(schema: &'schema Value, message_type: &str) -> &'schema Value {
    let message = schema["oneOf"]
        .as_array()
        .expect("a list of the messages")
        .iter()
        .find(|message| message["properties"]["type"]["const"] == message_type)
        .expect("the message type");
    &message["properties"]["content"]["properties"]
}

/// The limits are copies of the Zod schemas of `protocol.ts`, because the
/// shared definitions have them only in the JSON Schema
#[test]
fn the_limits_agree_with_the_json_schema() {
    let schema: Value = serde_json::from_str(UP_MESSAGE_SCHEMA).expect("the schema is JSON");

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

    let definitions = SharedDefinitions::load().expect("the definitions load");
    let limits = definitions.grpc_frame_limits();
    let frames = &content_properties(&schema, "grpc_frames")["frames"];
    assert_eq!(frames["maxItems"], limits.maximum_frames_per_batch);
    assert_eq!(
        frames["items"]["properties"]["bytes"]["maxLength"],
        limits.maximum_frame_bytes.div_ceil(3) * 4
    );
}

/// A batch with the maximum of frames, each with the maximum of bytes, fits
/// into one message of the relay service
#[test]
fn the_largest_frame_batch_fits_into_one_message() {
    let definitions = SharedDefinitions::load().expect("the definitions load");
    let limits = definitions.grpc_frame_limits();
    let frame = GrpcFrame {
        observed_at: IsoDateTime::parse("2026-11-29T09:52:10.250Z").expect("a valid time"),
        bytes: vec![0xff; limits.maximum_frame_bytes].into(),
    };
    let message = UpMessage::new(
        UpMessageBody::GrpcFrames(GrpcFramesContent {
            connector_id: ConnectorId::Grpc,
            connector_version: definitions.connector(ConnectorId::Grpc).version,
            game: GameContext {
                game_environment: Some("TECH-PREVIEW".to_owned()),
                game_build: Some("13220821".to_owned()),
                game_version: Some("4.10.201.48085".to_owned()),
            },
            frames: vec![frame; limits.maximum_frames_per_batch],
        }),
        CHANNEL_PROTOCOL_VERSION,
    );

    let text = serde_json::to_string(&message).expect("the message serializes");
    assert!(text.len() <= definitions.relay_limits().maximum_message_bytes);
}
