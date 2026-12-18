//! One call of the gRPC interface of the game: HTTP/2 without TLS (prior
//! knowledge), with the passphrase in the metadata. The game has no
//! reflection, thus the client sends the fixed paths and encodes the
//! messages itself.

use std::net::SocketAddr;

use bytes::{BufMut, Bytes, BytesMut};
use http::header::{AUTHORIZATION, CONTENT_TYPE, TE};
use http::{HeaderMap, Method, Request, StatusCode, Uri};
use tokio::net::TcpStream;
use tokio::task::JoinHandle;

use super::passphrase::GameTelemetryPassphrase;

pub(super) const GRPC_CONTENT_TYPE: &str = "application/grpc";

/// The gRPC status `UNAUTHENTICATED`: the passphrase is missing or wrong
pub(super) const UNAUTHENTICATED_STATUS: &str = "16";

/// The gRPC status `RESOURCE_EXHAUSTED`: for up to 1 second after a burst of
/// wrong passphrases, the game refuses each call, also with the correct
/// passphrase (see "Passphrase" of the official documentation)
pub(super) const RESOURCE_EXHAUSTED_STATUS: &str = "8";

/// The gRPC status `UNAVAILABLE` of a refused call: the game has no
/// passphrase yet (see "Passphrase" of the official documentation)
pub(super) const UNAVAILABLE_STATUS: &str = "14";

/// The gRPC status `OK`
pub(super) const OK_STATUS: &str = "0";

/// The prefix of each message: the flag of the compression and the length
const MESSAGE_PREFIX_LENGTH: usize = 5;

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
    /// The message is above the limit of the length of the framing
    #[error("the request message is too large")]
    MessageTooLarge,
    #[error("the game refused the call (HTTP status {status}, gRPC status {grpc_status:?})")]
    Refused {
        status: StatusCode,
        grpc_status: Option<String>,
    },
}

impl CallError {
    /// The gRPC status of a refused call
    pub(super) fn refused_grpc_status(&self) -> Option<&str> {
        match self {
            Self::Refused {
                grpc_status: Some(grpc_status),
                ..
            } => Some(grpc_status),
            _ => None,
        }
    }

    /// The game refused the passphrase
    pub(super) fn is_unauthenticated(&self) -> bool {
        self.refused_grpc_status() == Some(UNAUTHENTICATED_STATUS)
    }
}

/// The value of `grpc-status` in the headers or in the trailers
pub(super) fn grpc_status(headers: &HeaderMap) -> Option<&str> {
    headers
        .get("grpc-status")
        .and_then(|value| value.to_str().ok())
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

/// The message with the prefix of the framing, not compressed
fn frame_message(message: &[u8]) -> Result<Bytes, CallError> {
    let length = u32::try_from(message.len()).map_err(|_| CallError::MessageTooLarge)?;
    let mut framed = BytesMut::with_capacity(MESSAGE_PREFIX_LENGTH + message.len());
    framed.put_u8(0);
    framed.put_u32(length);
    framed.put_slice(message);
    Ok(framed.freeze())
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
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(CONTENT_TYPE, GRPC_CONTENT_TYPE)
        .header(TE, "trailers")
        .body(())?;
    // A passphrase of the parse always gives a valid value
    if let Some(authorization) = passphrase.authorization_value() {
        request.headers_mut().insert(AUTHORIZATION, authorization);
    }
    let framed_message = frame_message(message)?;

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
            grpc_status: grpc_status.map(str::to_owned),
        });
    }

    Ok(OpenCall {
        body,
        _connection: connection,
    })
}

#[cfg(test)]
mod tests {
    use http::StatusCode;

    use super::{CallError, frame_message};

    #[test]
    fn frames_a_message_with_its_length() {
        assert_eq!(frame_message(&[]).unwrap().as_ref(), [0, 0, 0, 0, 0]);
        assert_eq!(
            frame_message(&[0x0a, 0x01, 0x61]).unwrap().as_ref(),
            [0, 0, 0, 0, 3, 0x0a, 0x01, 0x61]
        );
    }

    #[test]
    fn only_the_grpc_status_16_is_a_refused_passphrase() {
        let refused = |grpc_status: Option<&str>| CallError::Refused {
            status: StatusCode::OK,
            grpc_status: grpc_status.map(str::to_owned),
        };
        assert!(refused(Some("16")).is_unauthenticated());
        assert!(!refused(Some("12")).is_unauthenticated());
        assert!(!refused(None).is_unauthenticated());
    }
}
