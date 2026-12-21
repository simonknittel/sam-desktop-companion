//! One call of the gRPC interface of the game: HTTP/2 without TLS (prior
//! knowledge), with the passphrase in the metadata. The game has no
//! reflection, thus the client sends the fixed paths and encodes the
//! messages itself.

use std::net::SocketAddr;

use bytes::Bytes;
use http::header::{AUTHORIZATION, CONTENT_TYPE, TE};
use http::{HeaderMap, Method, Request, StatusCode, Uri};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use super::framing::{FramingError, encode_message};
use super::passphrase::GameTelemetryPassphrase;

const GRPC_CONTENT_TYPE: &str = "application/grpc";

/// The `grpc-status` of the headers or of the trailers
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GrpcStatus {
    Code(u32),
    /// A value that is not a number
    NotValid,
}

impl GrpcStatus {
    pub(super) const OK: Self = Self::Code(0);

    /// `RESOURCE_EXHAUSTED`: for up to 1 second after a burst of wrong
    /// passphrases, the game refuses each call, also with the correct
    /// passphrase (see "Passphrase" of the official documentation)
    pub(super) const RESOURCE_EXHAUSTED: Self = Self::Code(8);

    /// `UNAVAILABLE` of a refused call: the game has no passphrase yet (see
    /// "Passphrase" of the official documentation)
    pub(super) const UNAVAILABLE: Self = Self::Code(14);

    /// `UNAUTHENTICATED`: the passphrase is missing or wrong
    pub(super) const UNAUTHENTICATED: Self = Self::Code(16);
}

/// Stops the task at its drop
pub(super) struct AbortOnDrop(pub(super) JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum CallError {
    #[error(transparent)]
    Connect(#[from] std::io::Error),
    #[error(transparent)]
    Http2(#[from] h2::Error),
    #[error(transparent)]
    Request(#[from] http::Error),
    #[error(transparent)]
    Framing(#[from] FramingError),
    #[error("the game refused the call (HTTP status {status}, gRPC status {grpc_status:?})")]
    Refused {
        status: StatusCode,
        grpc_status: Option<GrpcStatus>,
    },
}

/// The value of `grpc-status` in the headers or in the trailers
pub(super) fn grpc_status(headers: &HeaderMap) -> Option<GrpcStatus> {
    let text = headers.get("grpc-status")?.to_str().ok()?;
    Some(text.parse().map_or(GrpcStatus::NotValid, GrpcStatus::Code))
}

/// An HTTP/2 connection to the game, with the task that drives it. A drop
/// closes the connection.
pub(super) struct GameConnection {
    address: SocketAddr,
    client: h2::client::SendRequest<Bytes>,
    _connection: AbortOnDrop,
}

/// The response body of an accepted call, with its connection
pub(super) struct OpenCall {
    pub(super) body: h2::RecvStream,
    _connection: GameConnection,
}

/// Opens the TCP connection and starts HTTP/2
pub(super) async fn connect(address: SocketAddr) -> Result<GameConnection, CallError> {
    let socket = TcpStream::connect(address).await?;
    socket.set_nodelay(true)?;
    let (client, connection) = h2::client::handshake(socket).await?;
    let connection = AbortOnDrop(tokio::spawn(async move {
        // The calls get the error of the connection
        let _ = connection.await;
    }));
    Ok(GameConnection {
        address,
        client,
        _connection: connection,
    })
}

/// Sends the request message to the method of the path, and waits for the
/// headers of the response. A response with `grpc-status` in its headers
/// has no messages ("Trailers-Only"), for example for a wrong passphrase or
/// an unknown method: then the call is refused.
pub(super) async fn call(
    connection: GameConnection,
    path: &'static str,
    passphrase: &GameTelemetryPassphrase,
    message: &[u8],
) -> Result<OpenCall, CallError> {
    let uri = Uri::builder()
        .scheme("http")
        .authority(connection.address.to_string())
        .path_and_query(path)
        .build()?;
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(CONTENT_TYPE, GRPC_CONTENT_TYPE)
        .header(TE, "trailers")
        .header(AUTHORIZATION, passphrase.authorization_value())
        .body(())?;
    let framed_message = encode_message(message)?;

    let mut client = connection.client.clone().ready().await?;
    let (response, mut request_body) = client.send_request(request, false)?;
    request_body.send_data(framed_message, true)?;

    let (parts, body) = response.await?.into_parts();
    let is_grpc = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|content_type| content_type.starts_with(GRPC_CONTENT_TYPE));
    let grpc_status = grpc_status(&parts.headers);
    if parts.status != StatusCode::OK || !is_grpc || grpc_status.is_some() {
        return Err(CallError::Refused {
            status: parts.status,
            grpc_status,
        });
    }

    Ok(OpenCall {
        body,
        _connection: connection,
    })
}
