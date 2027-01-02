//! The WebSocket connection to the relay service: the handshake with the HTTP
//! client of the program, the limit of the message size, and a writer task
//! with a timeout for each write

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use reqwest::header::{
    CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, SEC_WEBSOCKET_VERSION, UPGRADE,
};
use reqwest::{StatusCode, Upgraded};
use tokio::sync::mpsc;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use url::Url;

use crate::http::{client_builder, describe_error};
use crate::protocol::ValueNotValidError;
use crate::settings::is_loopback_host;

/// Longer than a `wss://` URL of a host. The same limit as the browser runtime.
const MAXIMUM_RELAY_URL_LENGTH: usize = 2_048;

pub(crate) type WebSocket = WebSocketStream<Upgraded>;

pub(crate) type SocketReader = SplitStream<WebSocket>;

/// The socket is large, thus it is in a box
pub(crate) type OpenSocketFuture =
    Pin<Box<dyn Future<Output = Result<Box<WebSocket>, OpenSocketError>> + Send>>;

/// The WebSocket URL of the relay service (`ws` or `wss`)
#[derive(Clone, PartialEq, Eq)]
pub struct RelayUrl {
    /// With the scheme `http` or `https`: the handshake is an HTTP request
    handshake_url: Url,
    is_secure: bool,
}

impl RelayUrl {
    pub fn parse(text: &str) -> Result<Self, ValueNotValidError> {
        let not_valid = ValueNotValidError("relay URL");
        if text.len() > MAXIMUM_RELAY_URL_LENGTH {
            return Err(not_valid);
        }

        let mut handshake_url = Url::parse(text).map_err(|_| not_valid)?;
        let (is_secure, scheme) = match handshake_url.scheme() {
            "ws" => (false, "http"),
            "wss" => (true, "https"),
            _ => return Err(not_valid),
        };
        // The `hello` and the renewals send the connection token, thus a
        // `ws` URL is valid only for the local stack, like the SAM address
        // with `http`
        if !is_secure
            && !handshake_url
                .host()
                .is_some_and(|host| is_loopback_host(&host))
        {
            return Err(not_valid);
        }
        handshake_url.set_scheme(scheme).map_err(|()| not_valid)?;

        Ok(Self {
            handshake_url,
            is_secure,
        })
    }
}

impl fmt::Debug for RelayUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "RelayUrl({})", self.handshake_url)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum OpenSocketError {
    #[error("the HTTP client cannot be made")]
    Client,
    #[error("the relay service is not reachable")]
    NotReachable,
    #[error("the relay service did not accept the WebSocket handshake")]
    Handshake,
}

/// Opens the connection with the handshake of RFC 6455. The HTTP client makes
/// the connection, thus the system proxy and the certificate check are the same
/// as for the other requests. The channel bounds the time with the handshake
/// timeout.
pub(crate) fn open_socket(relay_url: RelayUrl, maximum_message_bytes: usize) -> OpenSocketFuture {
    Box::pin(async move {
        let mut builder = client_builder()
            .await
            .map_err(|_| OpenSocketError::Client)?
            .redirect(reqwest::redirect::Policy::none());
        // A proxy gives no tunnel to the local stack
        if !relay_url.is_secure {
            builder = builder.no_proxy();
        }
        let client = builder.build().map_err(|_| OpenSocketError::Client)?;

        let key = generate_key();
        let response = client
            .get(relay_url.handshake_url)
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_VERSION, "13")
            .header(SEC_WEBSOCKET_KEY, &key)
            .send()
            .await
            .map_err(not_reachable)?;
        let is_accepted = response.status() == StatusCode::SWITCHING_PROTOCOLS
            && response
                .headers()
                .get(SEC_WEBSOCKET_ACCEPT)
                .is_some_and(|value| {
                    value.as_bytes() == derive_accept_key(key.as_bytes()).as_bytes()
                });
        if !is_accepted {
            tracing::info!(
                status = response.status().as_u16(),
                "the relay service did not accept the handshake"
            );
            return Err(OpenSocketError::Handshake);
        }

        // A larger message from the relay service ends the connection
        let configuration = WebSocketConfig::default()
            .max_message_size(Some(maximum_message_bytes))
            .max_frame_size(Some(maximum_message_bytes));
        let stream = response.upgrade().await.map_err(not_reachable)?;
        Ok(Box::new(
            WebSocketStream::from_raw_socket(stream, Role::Client, Some(configuration)).await,
        ))
    })
}

fn not_reachable(error: reqwest::Error) -> OpenSocketError {
    tracing::info!(
        reason = describe_error(error),
        "the relay service is not reachable"
    );
    OpenSocketError::NotReachable
}

/// Sends the messages of one connection in their order, without a wait of
/// the channel. When the writer is dropped, the task sends the close frame.
pub(crate) struct SocketWriter {
    messages: mpsc::UnboundedSender<Message>,
}

impl SocketWriter {
    pub(crate) fn spawn(sink: SplitSink<WebSocket, Message>, write_timeout: Duration) -> Self {
        let (messages, receiver) = mpsc::unbounded_channel();
        tokio::spawn(write_messages(sink, receiver, write_timeout));
        Self { messages }
    }

    /// After a failed write, the messages go nowhere. The heartbeat of the
    /// channel then ends the connection.
    pub(crate) fn send(&self, message: Message) {
        let _ = self.messages.send(message);
    }
}

async fn write_messages(
    mut sink: SplitSink<WebSocket, Message>,
    mut messages: mpsc::UnboundedReceiver<Message>,
    write_timeout: Duration,
) {
    while let Some(message) = messages.recv().await {
        let result = tokio::time::timeout(write_timeout, sink.send(message)).await;
        if !matches!(result, Ok(Ok(()))) {
            return;
        }
    }

    let _ = tokio::time::timeout(write_timeout, sink.close()).await;
}

pub(crate) fn split_socket(
    socket: Box<WebSocket>,
    write_timeout: Duration,
) -> (SocketReader, SocketWriter) {
    let (sink, reader) = (*socket).split();
    (reader, SocketWriter::spawn(sink, write_timeout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_ws_only_for_a_loopback_host() {
        for valid in [
            "wss://relay.example.com/",
            "ws://localhost:5220/",
            "ws://127.0.0.1:1/",
            "ws://[::1]:1/",
        ] {
            assert!(RelayUrl::parse(valid).is_ok(), "{valid}");
        }
        assert!(RelayUrl::parse("ws://relay.example.com/").is_err());
    }
}
