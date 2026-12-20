//! The parts of the fake relay service that the tests of the channel and of
//! the runtime share. The fake relay service reads and writes the JSON of the
//! messages: the program writes only the messages of a runtime, and reads
//! only the messages of the relay service.

#![allow(dead_code, reason = "each test file uses a different part")]

use std::sync::atomic::{AtomicU32, Ordering};

use bytes::Bytes;
use companion_core::channel::{
    ConnectionTokenError, ConnectionTokenGrant, ConnectionTokenSource, RelayUrl,
};
use companion_core::protocol::{
    AcknowledgementErrorCode, CHANNEL_PROTOCOL_VERSION, ConnectionToken, FeedEntryKey, MessageId,
    RelayCloseReason, SharedDefinitions,
};
use futures_util::SinkExt;
use regex::Regex;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

const UP_MESSAGE_SCHEMA: &str =
    include_str!("../../../../shared/definitions/up-message.schema.json");

const BINARY_UP_MESSAGE_HEADER_SCHEMA: &str =
    include_str!("../../../../shared/definitions/binary-up-message-header.schema.json");

/// The schema of the message type in the shared definitions
fn message_schema(schema: &str, message_type: &str) -> Value {
    let schema: Value = serde_json::from_str(schema).expect("the schema is JSON");
    schema["oneOf"]
        .as_array()
        .expect("a list of the messages")
        .iter()
        .find(|message| message["properties"]["type"]["const"] == message_type)
        .expect("the message type")
        .clone()
}

/// Checks the content of an `announce` against the JSON Schema of the up
/// messages in the shared definitions
pub fn assert_valid_announcement(content: &Value) {
    let announce = message_schema(UP_MESSAGE_SCHEMA, "announce");
    assert_matches_schema(content, &announce["properties"]["content"], "content");
}

/// Knows only the keywords of the schemas of `announce` and of the binary
/// messages: a different keyword stops the test, thus a new rule of the schema cannot pass without a
/// check. Stricter than JSON Schema: a property that the schema does not
/// name stops the test, because the relay service removes it.
fn assert_matches_schema(value: &Value, schema: &Value, path: &str) {
    for (keyword, rule) in schema.as_object().expect("a schema") {
        match keyword.as_str() {
            "type" => {
                let expected_type = rule.as_str().expect("one type");
                let has_type = match expected_type {
                    "object" => value.is_object(),
                    "array" => value.is_array(),
                    "string" => value.is_string(),
                    "boolean" => value.is_boolean(),
                    "integer" => value.is_i64() || value.is_u64(),
                    "null" => value.is_null(),
                    other => panic!("{path}: the check does not know the type {other}"),
                };
                assert!(has_type, "{path} is not of the type {expected_type}");
            }
            "properties" => {
                let properties = rule.as_object().expect("the properties");
                for (name, property) in value.as_object().into_iter().flatten() {
                    let property_schema = properties
                        .get(name)
                        .unwrap_or_else(|| panic!("the schema has no {path}.{name}"));
                    assert_matches_schema(property, property_schema, &format!("{path}.{name}"));
                }
            }
            "required" => {
                for name in rule.as_array().expect("the required properties") {
                    let name = name.as_str().expect("a property name");
                    assert!(value.get(name).is_some(), "{path} has no {name}");
                }
            }
            "items" => {
                for (index, item) in value.as_array().into_iter().flatten().enumerate() {
                    assert_matches_schema(item, rule, &format!("{path}[{index}]"));
                }
            }
            "maxItems" => {
                let maximum = rule.as_u64().expect("a number");
                let count = value.as_array().map_or(0, Vec::len);
                assert!(
                    u64::try_from(count).is_ok_and(|count| count <= maximum),
                    "{path} has more than {maximum} items"
                );
            }
            "enum" => assert!(
                rule.as_array().expect("the values").contains(value),
                "{path}: {value} is not a value of the schema"
            ),
            "minimum" => assert!(value.as_f64() >= rule.as_f64(), "{path} is too small"),
            // The value of a missing property, for example `action_rules`
            // of an announcement of protocol 5. The program always sends
            // the property.
            "default" => assert!(!value.is_null(), "{path} is null"),
            "maximum" => assert!(value.as_f64() <= rule.as_f64(), "{path} is too large"),
            "const" => assert_eq!(value, rule, "{path} has a different value"),
            // `.nullable()`
            "anyOf" => {
                let option = rule
                    .as_array()
                    .expect("the options")
                    .iter()
                    .find(|option| (option["type"] == "null") == value.is_null())
                    .unwrap_or_else(|| panic!("{path} matches no option"));
                assert_matches_schema(value, option, path);
            }
            "maxLength" => {
                let length = value.as_str().map(|text| text.encode_utf16().count());
                assert!(
                    length.and_then(|length| u64::try_from(length).ok()) <= rule.as_u64(),
                    "{path} is too long"
                );
            }
            "pattern" => {
                let pattern = Regex::new(rule.as_str().expect("a pattern")).expect("a pattern");
                let text = value.as_str().expect("a text");
                assert!(pattern.is_match(text), "{path} does not match its pattern");
            }
            // Each format also has a pattern
            "format" => assert!(schema["pattern"].is_string(), "{path} has no pattern"),
            other => panic!("{path}: the check does not know the keyword {other}"),
        }
    }
}

/// Gives the tokens `token-1`, `token-2`, …
pub struct FakeTokenSource {
    relay_url: RelayUrl,
    token_count: AtomicU32,
}

impl FakeTokenSource {
    pub fn new(relay_url: RelayUrl) -> Self {
        Self {
            relay_url,
            token_count: AtomicU32::new(0),
        }
    }
}

impl ConnectionTokenSource for FakeTokenSource {
    async fn request_connection_token(&self) -> Result<ConnectionTokenGrant, ConnectionTokenError> {
        let token_number = self.token_count.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(ConnectionTokenGrant {
            token: ConnectionToken::parse(&format!("token-{token_number}")).expect("a valid token"),
            relay_url: self.relay_url.clone(),
        })
    }
}

/// A message of the runtime
#[derive(Clone, Debug)]
pub struct ReceivedMessage {
    pub message_type: String,
    /// Empty for `grpc_live_frames`, which has no id
    pub id: String,
    /// 0 for `grpc_live_frames`, which has no version
    pub protocol_version: u64,
    pub content: Value,
    /// The frames of a binary message
    pub frames: Vec<Bytes>,
}

impl ReceivedMessage {
    /// None for a message of the WebSocket protocol, for example a ping
    pub fn read(message: &Message) -> Option<Self> {
        match message {
            Message::Text(text) => Some(Self::parse(text.as_str())),
            Message::Binary(bytes) => Some(Self::parse_binary(bytes)),
            _ => None,
        }
    }

    /// Like `parseBinaryUpMessage` of SAM
    fn parse_binary(message: &Bytes) -> Self {
        let mut frames = message.clone();
        let header_length = u32::from_le_bytes(frames.split_to(4)[..].try_into().expect("4 bytes"));
        let header = frames.split_to(usize::try_from(header_length).expect("a length"));
        let header: Value = serde_json::from_slice(&header).expect("a header in JSON");
        let message_type = header["type"].as_str().expect("a type").to_owned();
        assert_matches_schema(
            &header,
            &message_schema(BINARY_UP_MESSAGE_HEADER_SCHEMA, &message_type),
            "header",
        );

        let frames = unpack_frames(&frames);
        assert_eq!(header["content"]["frame_count"], frames.len());
        Self {
            message_type,
            id: header["id"].as_str().unwrap_or_default().to_owned(),
            protocol_version: header["protocol_version"].as_u64().unwrap_or_default(),
            content: header["content"].clone(),
            frames,
        }
    }

    fn parse(text: &str) -> Self {
        let message: Value = serde_json::from_str(text).expect("a message in JSON");
        Self {
            message_type: message["type"].as_str().expect("a type").to_owned(),
            id: message["id"].as_str().expect("an id").to_owned(),
            protocol_version: message["protocol_version"]
                .as_u64()
                .expect("a protocol version"),
            content: message["content"].clone(),
            frames: Vec::new(),
        }
    }

    /// The content in the JSON of the types of the program
    pub fn assert_content(&self, message_type: &str, expected: impl serde::Serialize) {
        assert_eq!(self.message_type, message_type);
        assert_eq!(
            self.content,
            serde_json::to_value(expected).expect("the content serializes")
        );
    }
}

/// A message of the relay service in the protocol version of the channel
fn create_down_message(message_type: &str, content: Value) -> Message {
    Message::text(
        json!({
            "type": message_type,
            "id": MessageId::generate().as_str(),
            "protocol_version": CHANNEL_PROTOCOL_VERSION,
            "content": content,
        })
        .to_string(),
    )
}

pub fn welcome() -> Message {
    create_down_message("welcome", json!({}))
}

pub fn refusal(reason: RelayCloseReason) -> Message {
    create_down_message("refusal", json!({ "reason": reason.as_str() }))
}

/// The `ack` of an accepted message
pub fn accepted(message: &ReceivedMessage, new_entry_count: Option<u32>) -> Message {
    let mut content = json!({ "message_id": message.id, "result": "accepted" });
    if let Some(new_entry_count) = new_entry_count {
        content["new_entry_count"] = json!(new_entry_count);
    }
    create_down_message("ack", content)
}

/// The `ack` of a refused message
pub fn refused(message: &ReceivedMessage, error_code: AcknowledgementErrorCode) -> Message {
    create_down_message(
        "ack",
        json!({ "message_id": message.id, "result": "refused", "error_code": error_code.as_str() }),
    )
}

/// An `action_request` of `game_actions`
pub fn action_request(
    request_id: &MessageId,
    action_name: &str,
    hold_milliseconds: Option<u32>,
    time_to_live_milliseconds: u32,
) -> Message {
    create_down_message(
        "action_request",
        json!({
            "request_id": request_id.as_str(),
            "capability_id": "game_actions",
            "capability_version": 1,
            "action_name": action_name,
            "hold_milliseconds": hold_milliseconds,
            "time_to_live_milliseconds": time_to_live_milliseconds,
        }),
    )
}

/// None turns the live lane off
pub fn live_lane(interval_milliseconds: Option<u32>) -> Message {
    create_down_message(
        "live_lane",
        json!({ "interval_milliseconds": interval_milliseconds }),
    )
}

/// Checks the content of an `action_result` like `actionResultContentSchema`
/// of SAM, and gives the result and the reason
pub fn read_action_result(message: &ReceivedMessage) -> (String, String, Option<String>) {
    assert_eq!(message.message_type, "action_result");
    let content = message.content.as_object().expect("an object");
    assert_eq!(content.len(), 3, "only the fields of the schema");
    let request_id = content["request_id"].as_str().expect("a request id");
    assert!(MessageId::parse(request_id).is_ok());
    let result = content["result"].as_str().expect("a result").to_owned();
    assert!(["applied", "refused", "expired", "failed"].contains(&result.as_str()));
    let reason = match &content["reason"] {
        Value::Null => None,
        Value::String(reason) => {
            assert!(
                (1..=64).contains(&reason.len())
                    && reason.bytes().all(|byte| byte.is_ascii_lowercase()
                        || byte.is_ascii_digit()
                        || byte == b'_'),
                "{reason} is not a valid reason"
            );
            Some(reason.clone())
        }
        other => panic!("{other} is not a valid reason"),
    };
    assert_eq!(result == "applied", reason.is_none());
    (request_id.to_owned(), result, reason)
}

pub fn feed_entry_keys(
    request: &ReceivedMessage,
    keys: &[FeedEntryKey],
    next_page_cursor: Option<&FeedEntryKey>,
) -> Message {
    create_down_message(
        "feed_entry_keys",
        json!({
            "message_id": request.id,
            "keys": keys.iter().map(FeedEntryKey::as_str).collect::<Vec<_>>(),
            "next_page_cursor": next_page_cursor.map(FeedEntryKey::as_str),
        }),
    )
}

/// Like the relay service: the `close` message, then the close code
pub async fn close(
    socket: &mut WebSocketStream<TcpStream>,
    definitions: &SharedDefinitions,
    reason: RelayCloseReason,
) {
    let message = create_down_message("close", json!({ "reason": reason.as_str() }));
    // The client can close the connection first
    let _ = socket.send(message).await;
    let frame = CloseFrame {
        code: definitions.close_code(reason).into(),
        reason: "".into(),
    };
    let _ = socket.close(Some(frame)).await;
}

/// Above the bytes of each message of the tests
const MAXIMUM_UNPACKED_BYTES: usize = 4_000_000;

/// The compressed frames of a binary message, as SAM reads them
fn unpack_frames(compressed: &[u8]) -> Vec<Bytes> {
    let mut packed = if compressed.is_empty() {
        Bytes::new()
    } else {
        zstd::bulk::decompress(compressed, MAXIMUM_UNPACKED_BYTES)
            .expect("valid frames")
            .into()
    };

    let mut frames = Vec::new();
    while !packed.is_empty() {
        let header = packed.split_to(8);
        let length = u32::from_le_bytes(header[4..].try_into().expect("4 bytes"));
        frames.push(packed.split_to(usize::try_from(length).expect("a length")));
    }
    frames
}
