//! The parts of the fake relay service that the tests of the channel and of
//! the runtime share. The fake relay service reads and writes the JSON of the
//! messages: the program writes only the messages of a runtime, and reads
//! only the messages of the relay service.

#![allow(dead_code, reason = "each test file uses a different part")]

use std::sync::atomic::{AtomicU32, Ordering};

use companion_core::channel::{
    CHANNEL_PROTOCOL_VERSION, ConnectionTokenError, ConnectionTokenGrant, ConnectionTokenSource,
    RelayUrl,
};
use companion_core::protocol::{
    AcknowledgementErrorCode, ConnectionToken, FeedEntryKey, MessageId, RelayCloseReason,
    SharedDefinitions,
};
use futures_util::SinkExt;
use serde_json::{Value, json};
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;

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
    pub id: String,
    pub protocol_version: u64,
    pub content: Value,
}

impl ReceivedMessage {
    pub fn parse(text: &str) -> Self {
        let message: Value = serde_json::from_str(text).expect("a message in JSON");
        Self {
            message_type: message["type"].as_str().expect("a type").to_owned(),
            id: message["id"].as_str().expect("an id").to_owned(),
            protocol_version: message["protocol_version"]
                .as_u64()
                .expect("a protocol version"),
            content: message["content"].clone(),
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
