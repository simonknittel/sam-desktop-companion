//! The WebSocket connection to the relay service: the TCP connection with
//! "Happy Eyeballs", TLS with the root certificates of the operating system,
//! the limit of the message size, and a writer task with a timeout for each
//! write

use std::collections::VecDeque;
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use futures_util::stream::{FuturesUnordered, SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use rustls::ClientConfig;
use tokio::net::TcpStream;
use tokio::sync::{OnceCell, mpsc, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

use crate::protocol::ValueNotValidError;
use crate::tls::{TlsConfigurationError, load_client_configuration};

/// Longer than a `wss://` URL of a host. The same limit as the browser runtime.
const MAXIMUM_RELAY_URL_LENGTH: usize = 2_048;

const DEFAULT_WEBSOCKET_PORT: u16 = 80;
const DEFAULT_SECURE_WEBSOCKET_PORT: u16 = 443;

/// The recommended "Connection Attempt Delay" of RFC 8305
const CONNECTION_ATTEMPT_DELAY: Duration = Duration::from_millis(250);

pub(crate) type WebSocket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(crate) type SocketReader = SplitStream<WebSocket>;

/// The socket is large, thus it is in a box
pub(crate) type OpenSocketFuture =
    Pin<Box<dyn Future<Output = Result<Box<WebSocket>, OpenSocketError>> + Send>>;

/// The WebSocket URL of the relay service (`ws` or `wss`)
#[derive(Clone, PartialEq, Eq)]
pub struct RelayUrl {
    uri: Uri,
    /// Without the brackets of an IPv6 address
    host: String,
    port: u16,
}

impl RelayUrl {
    pub fn parse(text: &str) -> Result<Self, ValueNotValidError> {
        let not_valid = ValueNotValidError("relay URL");
        if text.len() > MAXIMUM_RELAY_URL_LENGTH {
            return Err(not_valid);
        }

        let uri: Uri = text.parse().map_err(|_| not_valid)?;
        let default_port = match uri.scheme_str() {
            Some("ws") => DEFAULT_WEBSOCKET_PORT,
            Some("wss") => DEFAULT_SECURE_WEBSOCKET_PORT,
            _ => return Err(not_valid),
        };
        let host = uri.host().ok_or(not_valid)?;
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host)
            .to_owned();
        let port = uri.port_u16().unwrap_or(default_port);

        let relay_url = Self { uri, host, port };
        if !relay_url.is_secure() && !is_loopback_host(&relay_url.host) {
            return Err(not_valid);
        }
        Ok(relay_url)
    }

    fn is_secure(&self) -> bool {
        self.uri.scheme_str() == Some("wss")
    }
}

/// The `hello` and the renewals send the connection token, thus a `ws` URL
/// is valid only for the local stack, like the SAM address with `http`
fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

impl fmt::Debug for RelayUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "RelayUrl({})", self.uri)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum OpenSocketError {
    #[error(transparent)]
    Tls(#[from] TlsConfigurationError),
    #[error("the TCP connection failed")]
    TcpConnection,
    #[error("the WebSocket handshake failed")]
    Handshake,
}

/// The TLS configuration of the client. The channel makes it at the first
/// `wss` connection, because the read of the root certificates takes some
/// time, and a connection to the local stack (`ws`) does not need it.
#[derive(Default)]
pub(crate) struct TlsConfiguration {
    client_configuration: OnceCell<Arc<ClientConfig>>,
}

impl TlsConfiguration {
    async fn get(&self) -> Result<Arc<ClientConfig>, OpenSocketError> {
        self.client_configuration
            .get_or_try_init(|| async { load_client_configuration().await.map(Arc::new) })
            .await
            .cloned()
            .map_err(OpenSocketError::from)
    }
}

/// Alternates the address families, and starts with the family of the first
/// address of the DNS answer (section 4 of RFC 8305)
fn interleave_address_families(addresses: Vec<SocketAddr>) -> VecDeque<SocketAddr> {
    let is_first_family_ipv6 = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (first_family, second_family): (Vec<_>, Vec<_>) = addresses
        .into_iter()
        .partition(|address| address.is_ipv6() == is_first_family_ipv6);

    let mut first_family = first_family.into_iter();
    let mut second_family = second_family.into_iter();
    let mut interleaved = VecDeque::new();
    loop {
        match (first_family.next(), second_family.next()) {
            (None, None) => return interleaved,
            (first, second) => interleaved.extend(first.into_iter().chain(second)),
        }
    }
}

/// Gives the first TCP connection that succeeds ("Happy Eyeballs", RFC 8305).
/// The next attempt starts after `CONNECTION_ATTEMPT_DELAY` next to the
/// running attempts, or at once after a failed attempt.
///
/// Reason: on a machine with a broken IPv6 network (for example some WSL2
/// installations), a connection to an IPv6 address hangs until the timeout
/// of the operating system, and the DNS answer often gives the IPv6
/// addresses first. One attempt after the other (`TcpStream::connect` with a
/// host name) would then wait for each IPv6 address before it tries IPv4.
/// The handshake timeout of the channel bounds the full time.
async fn connect_to_first_address(
    mut addresses: VecDeque<SocketAddr>,
) -> Result<TcpStream, OpenSocketError> {
    let mut attempts = FuturesUnordered::new();
    loop {
        if attempts.is_empty() {
            let address = addresses
                .pop_front()
                .ok_or(OpenSocketError::TcpConnection)?;
            attempts.push(TcpStream::connect(address));
        }

        tokio::select! {
            Some(result) = attempts.next() => match result {
                Ok(stream) => return Ok(stream),
                Err(_) => {
                    if let Some(address) = addresses.pop_front() {
                        attempts.push(TcpStream::connect(address));
                    }
                }
            },
            () = tokio::time::sleep(CONNECTION_ATTEMPT_DELAY), if !addresses.is_empty() => {
                if let Some(address) = addresses.pop_front() {
                    attempts.push(TcpStream::connect(address));
                }
            }
            else => return Err(OpenSocketError::TcpConnection),
        }
    }
}

async fn connect_tcp(relay_url: &RelayUrl) -> Result<TcpStream, OpenSocketError> {
    let addresses = tokio::net::lookup_host((relay_url.host.as_str(), relay_url.port))
        .await
        .map_err(|_| OpenSocketError::TcpConnection)?
        .collect();
    let stream = connect_to_first_address(interleave_address_families(addresses)).await?;
    // Without the delay of Nagle's algorithm for the small messages, for
    // example the heartbeats, like the WebSocket of a browser
    stream
        .set_nodelay(true)
        .map_err(|_| OpenSocketError::TcpConnection)?;
    Ok(stream)
}

/// Opens the connection: TCP, TLS for `wss`, and the WebSocket handshake. The
/// channel bounds the time with the handshake timeout.
pub(crate) fn open_socket(
    relay_url: RelayUrl,
    tls_configuration: Arc<TlsConfiguration>,
    maximum_message_bytes: usize,
) -> OpenSocketFuture {
    Box::pin(async move {
        let connector = if relay_url.is_secure() {
            Connector::Rustls(tls_configuration.get().await?)
        } else {
            Connector::Plain
        };
        // A larger message from the relay service ends the connection
        let configuration = WebSocketConfig::default()
            .max_message_size(Some(maximum_message_bytes))
            .max_frame_size(Some(maximum_message_bytes));

        let stream = connect_tcp(&relay_url).await?;
        let (socket, _response) = tokio_tungstenite::client_async_tls_with_config(
            relay_url.uri,
            stream,
            Some(configuration),
            Some(connector),
        )
        .await
        .map_err(|_| OpenSocketError::Handshake)?;
        Ok(Box::new(socket))
    })
}

/// Sends the messages of one connection in their order, without a wait of
/// the channel. When the writer is dropped, the task sends the close frame.
pub(crate) struct SocketWriter {
    messages: mpsc::UnboundedSender<Message>,
    /// The messages that the operating system does not have yet
    unwritten_count: Arc<watch::Sender<usize>>,
}

impl SocketWriter {
    pub(crate) fn spawn(sink: SplitSink<WebSocket, Message>, write_timeout: Duration) -> Self {
        let (messages, receiver) = mpsc::unbounded_channel();
        let unwritten_count = Arc::new(watch::Sender::new(0));
        tokio::spawn(write_messages(
            sink,
            receiver,
            Arc::clone(&unwritten_count),
            write_timeout,
        ));
        Self {
            messages,
            unwritten_count,
        }
    }

    /// After a failed write, the messages go nowhere. The heartbeat of the
    /// channel then ends the connection.
    pub(crate) fn send(&self, message: Message) {
        self.unwritten_count.send_modify(|count| *count += 1);
        let _ = self.messages.send(message);
    }

    pub(crate) fn has_unwritten_messages(&self) -> bool {
        *self.unwritten_count.borrow() > 0
    }

    /// Never ends after a failed write
    pub(crate) async fn wait_until_written(&self) {
        let mut unwritten_count = self.unwritten_count.subscribe();
        // The writer has the sender, thus the wait does not fail
        let _ = unwritten_count.wait_for(|count| *count == 0).await;
    }
}

async fn write_messages(
    mut sink: SplitSink<WebSocket, Message>,
    mut messages: mpsc::UnboundedReceiver<Message>,
    unwritten_count: Arc<watch::Sender<usize>>,
    write_timeout: Duration,
) {
    while let Some(message) = messages.recv().await {
        let result = tokio::time::timeout(write_timeout, sink.send(message)).await;
        if !matches!(result, Ok(Ok(()))) {
            return;
        }
        unwritten_count.send_modify(|count| *count = count.saturating_sub(1));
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

    /// The live lane waits while a message before it blocks the socket
    #[tokio::test]
    async fn tells_when_the_socket_has_all_messages() {
        // Together above the buffers of the operating system
        const MESSAGE_COUNT: usize = 3;
        const MESSAGE_BYTES: usize = 8 * 1024 * 1024;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port");
        let address = listener.local_addr().expect("a local address");
        let relay_url = RelayUrl::parse(&format!("ws://{address}/")).expect("a valid URL");
        let server = async {
            let (stream, _) = listener.accept().await.expect("a connection");
            tokio_tungstenite::accept_async(stream)
                .await
                .expect("a handshake")
        };
        let client = open_socket(relay_url, Arc::default(), MESSAGE_BYTES);
        let (mut server, client) = tokio::join!(server, client);
        let (_reader, writer) =
            split_socket(client.expect("an open socket"), Duration::from_secs(30));

        assert!(!writer.has_unwritten_messages());
        for _ in 0..MESSAGE_COUNT {
            writer.send(Message::binary(vec![0; MESSAGE_BYTES]));
        }
        let wait = tokio::time::timeout(Duration::from_millis(300), writer.wait_until_written());
        assert!(wait.await.is_err());
        assert!(writer.has_unwritten_messages());

        for _ in 0..MESSAGE_COUNT {
            server.next().await.expect("a message").expect("a message");
        }
        tokio::time::timeout(Duration::from_secs(5), writer.wait_until_written())
            .await
            .expect("the socket has the messages in time");
        assert!(!writer.has_unwritten_messages());
    }

    /// TEST-NET-1 (RFC 5737): no host answers. A network drops the packets
    /// (the attempt hangs) or refuses them at once.
    const ADDRESS_WITHOUT_ANSWER: &str = "192.0.2.1:9";

    #[tokio::test]
    async fn does_not_wait_for_an_address_that_does_not_answer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("a free port");
        let address_without_answer: SocketAddr =
            ADDRESS_WITHOUT_ANSWER.parse().expect("a valid address");
        let addresses = VecDeque::from([
            address_without_answer,
            listener.local_addr().expect("a local address"),
        ]);

        // Far below the connection timeout of the operating systems
        let stream =
            tokio::time::timeout(Duration::from_secs(2), connect_to_first_address(addresses))
                .await
                .expect("a connection in time")
                .expect("a connection");
        assert_eq!(
            stream.peer_addr().expect("a peer address"),
            listener.local_addr().expect("a local address")
        );
    }
}
