//! The protocol against the shared test data and the shared definitions of SAM

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};

use super::enums::{DownMessageType, UpMessageType};
use super::parse::{
    MAXIMUM_ACTION_NAME_LENGTH, MAXIMUM_LIVE_INTERVAL_MILLISECONDS,
    MINIMUM_LIVE_INTERVAL_MILLISECONDS,
};
use super::values::{
    MAXIMUM_ACTION_RESULT_REASON_LENGTH, MAXIMUM_RUNTIME_VERSION_LENGTH, MAXIMUM_TOKEN_LENGTH,
};
use super::{
    AcknowledgementErrorCode, ActionRequestContent, ActionResult, CHANNEL_PROTOCOL_VERSION,
    CapabilityId, ConnectorId, DownMessageBody, MessageId, RelayCloseReason, RuntimeKind,
    SharedDefinitions, parse_down_message,
};
use crate::log_file::test_support::rules;

const PROTOCOL_MESSAGE_CASES: &str =
    include_str!("../../../../shared/fixtures/protocol-messages/cases.json");
const UP_MESSAGE_SCHEMA: &str =
    include_str!("../../../../shared/definitions/up-message.schema.json");
const BINARY_UP_MESSAGE_HEADER_SCHEMA: &str =
    include_str!("../../../../shared/definitions/binary-up-message-header.schema.json");
const DOWN_MESSAGE_SCHEMA: &str =
    include_str!("../../../../shared/definitions/down-message.schema.json");
const PROTOCOL: &str = include_str!("../../../../shared/definitions/protocol.json");
const CATALOG: &str = include_str!("../../../../shared/definitions/catalog.json");
const LOG_FILE_HEADER: &str = include_str!("../../../../shared/definitions/log-file-header.json");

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

/// The up messages of the cases are for the relay service: the fake relay
/// services of the integration tests check each message of the program
/// against the JSON Schema
#[test]
fn gives_the_validity_of_each_shared_down_message() {
    let definitions = SharedDefinitions::load().expect("the definitions load");
    let cases: Cases = serde_json::from_str(PROTOCOL_MESSAGE_CASES).expect("the cases are JSON");

    for case in cases
        .cases
        .into_iter()
        .filter(|case| case.direction == "down")
    {
        let message = parse_down_message(&case.message.to_string(), &definitions)
            .map(|message| serde_json::to_value(message).expect("the message serializes"));
        assert_eq!(message.is_ok(), case.valid, "{}", case.description);

        // The serialization of a parsed message is the same message without
        // the unknown fields
        if let Ok(serialized) = message {
            let mut expected = case.message.clone();
            if let Some(content) = expected["content"].as_object_mut() {
                content.remove("unknown_field");
            }
            assert_eq!(serialized, expected, "{}", case.description);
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
        texts(UpMessageType::ALL.iter().map(|value| value.as_str())),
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
    assert_eq!(
        capability_ids,
        schema_values(UP_MESSAGE_SCHEMA, "capability_id")
    );
    assert_eq!(
        texts(ActionResult::ALL.iter().map(|value| value.as_str())),
        schema_values(UP_MESSAGE_SCHEMA, "result"),
    );

    // The parse accepts each name of the schema of SAM
    let action_names = schema_values(DOWN_MESSAGE_SCHEMA, "action_name");
    assert!(!action_names.is_empty());
    assert!(
        action_names
            .iter()
            .all(|name| name.len() <= MAXIMUM_ACTION_NAME_LENGTH)
    );

    // The log file connector sends the types of the patterns. The schema
    // also has the retired types, which a runtime of an older release sends
    let pattern_types: BTreeSet<String> = rules()
        .entry_types()
        .map(|(entry_type, _)| entry_type.to_owned())
        .collect();
    let schema: Value = serde_json::from_str(UP_MESSAGE_SCHEMA).expect("the schema is JSON");
    let mut schema_types = BTreeSet::new();
    collect_schema_values(log_entry_schema(&schema), "type", &mut schema_types);
    assert!(!pattern_types.is_empty());
    assert!(pattern_types.is_subset(&schema_types));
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

/// The connectors check the game values of a log entry and of the two binary
/// messages with the checks of the header rule of the log files. The relay
/// service accepts each value that passes them.
#[test]
fn the_check_of_the_header_values_agrees_with_the_schema() {
    let header: Value = serde_json::from_str(LOG_FILE_HEADER).expect("the header rule is JSON");
    let schema: Value = serde_json::from_str(UP_MESSAGE_SCHEMA).expect("the schema is JSON");
    let entry = log_entry_schema(&schema);
    let binary_schema: Value =
        serde_json::from_str(BINARY_UP_MESSAGE_HEADER_SCHEMA).expect("the schema is JSON");
    let binary_messages = ["grpc_frame_block", "grpc_live_frames"]
        .map(|message_type| content_properties(&binary_schema, message_type));
    let fields = header["fields"].as_array().expect("a list");
    assert_eq!(fields.len(), 2);

    for field in fields {
        let name = field["field"].as_str().expect("a text");
        assert_value_check(&entry["properties"][name], field, name);
        for message in binary_messages {
            assert_value_check(&message[name], field, name);
        }
        assert!(
            entry["required"]
                .as_array()
                .expect("a list")
                .contains(&Value::from(name)),
            "{name}"
        );
    }
    for message in binary_messages {
        assert_value_check(
            &message["game_version"],
            &header["game_version"],
            "game_version",
        );
    }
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

/// The schema of the content of the message type
fn content_schema<'schema>(schema: &'schema Value, message_type: &str) -> &'schema Value {
    let message = schema["oneOf"]
        .as_array()
        .expect("a list of the messages")
        .iter()
        .find(|message| message["properties"]["type"]["const"] == message_type)
        .expect("the message type");
    &message["properties"]["content"]
}

/// The properties of the content of the message type
fn content_properties<'schema>(schema: &'schema Value, message_type: &str) -> &'schema Value {
    &content_schema(schema, message_type)["properties"]
}

/// The schema of one entry of a `feed_entries` batch of `log_entries`. The
/// content of `feed_entries` has one schema for each feed capability.
fn log_entry_schema(schema: &Value) -> &Value {
    let log_entries = content_schema(schema, "feed_entries")["oneOf"]
        .as_array()
        .expect("a list of the feed capabilities")
        .iter()
        .find(|content| content["properties"]["capability_id"]["const"] == "log_entries")
        .expect("the content of log_entries");
    &log_entries["properties"]["entries"]["items"]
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

    assert_eq!(
        content_properties(&schema, "action_result")["reason"]["anyOf"][0]["pattern"],
        format!("^[a-z0-9_]{{1,{MAXIMUM_ACTION_RESULT_REASON_LENGTH}}}$")
    );

    let definitions = SharedDefinitions::load().expect("the definitions load");
    let down_schema: Value = serde_json::from_str(DOWN_MESSAGE_SCHEMA).expect("the schema is JSON");
    let action_request = content_properties(&down_schema, "action_request");
    let action_limits = definitions.game_action_limits();
    assert_eq!(
        action_request["hold_milliseconds"]["anyOf"][0]["maximum"],
        action_limits.maximum_hold_milliseconds
    );
    assert_eq!(
        action_request["time_to_live_milliseconds"]["maximum"],
        action_limits.time_to_live_milliseconds
    );
    assert_eq!(
        action_request["capability_version"]["const"],
        definitions.capability(CapabilityId::GameActions).version
    );

    let live_interval =
        &content_properties(&down_schema, "live_lane")["interval_milliseconds"]["anyOf"][0];
    assert_eq!(live_interval["minimum"], MINIMUM_LIVE_INTERVAL_MILLISECONDS);
    assert_eq!(live_interval["maximum"], MAXIMUM_LIVE_INTERVAL_MILLISECONDS);

    let limits = definitions.grpc_frame_limits();
    let binary_schema: Value =
        serde_json::from_str(BINARY_UP_MESSAGE_HEADER_SCHEMA).expect("the schema is JSON");
    assert_eq!(
        content_properties(&binary_schema, "grpc_frame_block")["frame_count"]["maximum"],
        limits.maximum_frames_per_block
    );
    assert_eq!(
        content_properties(&binary_schema, "grpc_live_frames")["frame_count"]["maximum"],
        limits.maximum_frames_per_live_message
    );
}

fn action_request(content: Value) -> Value {
    json!({
        "type": "action_request",
        "id": "3f1c2b7a-9d4e-4f6a-8b2c-1e5d7a9c0b3e",
        "protocol_version": CHANNEL_PROTOCOL_VERSION,
        "content": content,
    })
}

/// The cases of `actionRequestContentSchema` of `protocol.ts`. The shared
/// test data has no cases of the actions yet.
#[test]
fn parses_the_action_requests_like_the_schema() {
    let definitions = SharedDefinitions::load().expect("the definitions load");
    let valid = json!({
        "request_id": "0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10",
        "capability_id": "game_actions",
        "capability_version": 1,
        "action_name": "v_invoke_ping",
        "hold_milliseconds": 500,
        "time_to_live_milliseconds": 10000,
    });
    let message = parse_down_message(&action_request(valid.clone()).to_string(), &definitions)
        .expect("a valid request");
    assert_eq!(
        message.body,
        DownMessageBody::ActionRequest(ActionRequestContent {
            request_id: MessageId::parse("0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10")
                .expect("a valid id"),
            capability_id: CapabilityId::GameActions,
            capability_version: 1,
            action_name: "v_invoke_ping".to_owned(),
            hold_milliseconds: Some(500),
            time_to_live_milliseconds: 10_000,
        })
    );

    let with = |key: &str, value: Value| {
        let mut content = valid.clone();
        content[key] = value;
        parse_down_message(&action_request(content).to_string(), &definitions)
    };
    assert!(with("hold_milliseconds", Value::Null).is_ok());
    // A newer SAM can know more actions: the game checks the name
    assert!(with("action_name", json!("v_new_action")).is_ok());
    for (key, value) in [
        ("capability_id", json!("log_entries")),
        ("capability_version", json!(2)),
        ("action_name", json!("")),
        (
            "action_name",
            json!("a".repeat(MAXIMUM_ACTION_NAME_LENGTH + 1)),
        ),
        ("hold_milliseconds", json!(0)),
        ("hold_milliseconds", json!(10_001)),
        ("hold_milliseconds", json!(1.5)),
        ("time_to_live_milliseconds", json!(0)),
        ("time_to_live_milliseconds", json!(10_001)),
        ("time_to_live_milliseconds", Value::Null),
        ("request_id", json!("not-a-uuid")),
    ] {
        assert!(with(key, value.clone()).is_err(), "{key}: {value}");
    }
    let mut without_hold = valid.clone();
    without_hold
        .as_object_mut()
        .expect("an object")
        .remove("hold_milliseconds");
    assert!(parse_down_message(&action_request(without_hold).to_string(), &definitions).is_err());
}
