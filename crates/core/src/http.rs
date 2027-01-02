//! The HTTP clients of the program: the requests to SAM, the handshake of the
//! relay service and the releases of the program. They use the proxy of the
//! operating system, like a browser. The connector of `hyper-util` tries the
//! other address family 300 milliseconds after the first one ("Happy
//! Eyeballs"), thus a broken IPv6 network does not block a request.

use std::error::Error;
use std::time::Duration;

use reqwest::{Client, ClientBuilder, Response};
use rustls::ClientConfig;
use tokio::sync::OnceCell;

use crate::tls::client_configuration;

/// For each request, from the start of the connection to the end of the
/// answer
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const USER_AGENT: &str = concat!("sam-desktop-companion/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum HttpError {
    #[error("the HTTP client cannot be made")]
    Client,
    #[error("the request did not get a full answer in time")]
    Request,
    #[error("the answer is larger than the limit")]
    AnswerTooLarge,
}

#[derive(Default)]
pub(crate) struct HttpClient {
    client: OnceCell<Client>,
}

/// The TLS configuration, the connect timeout and the user agent of each
/// HTTP client of the program
pub(crate) async fn client_builder() -> Result<ClientBuilder, HttpError> {
    let tls_configuration = client_configuration()
        .await
        .map_err(|_| HttpError::Client)?;
    Ok(Client::builder()
        .tls_backend_preconfigured(ClientConfig::clone(&tls_configuration))
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(USER_AGENT))
}

impl HttpClient {
    /// Makes the client at the first request, because the read of the root
    /// certificates takes some time
    pub(crate) async fn get(&self) -> Result<&Client, HttpError> {
        self.client
            .get_or_try_init(|| async {
                // No redirects: SAM answers each request directly, and a
                // redirect must not send a token to a different address
                client_builder()
                    .await?
                    .redirect(reqwest::redirect::Policy::none())
                    .timeout(REQUEST_TIMEOUT)
                    .build()
                    .map_err(|_| HttpError::Client)
            })
            .await
    }
}

/// The error with its causes, for the diagnostics log. Without the URL: it can
/// contain a secret, for example the signature of a download address.
pub(crate) fn describe_error(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut description = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        description.push_str(": ");
        description.push_str(&cause.to_string());
        source = cause.source();
    }
    description
}

/// So that a broken answer cannot fill the memory
pub(crate) async fn read_body(
    mut response: Response,
    maximum_bytes: usize,
) -> Result<Vec<u8>, HttpError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| HttpError::Request)? {
        if body.len() + chunk.len() > maximum_bytes {
            return Err(HttpError::AnswerTooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
