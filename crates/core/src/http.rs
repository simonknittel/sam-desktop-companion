//! The HTTP client of the requests to SAM. The connector of `hyper-util` tries
//! the other address family 300 milliseconds after the first one ("Happy
//! Eyeballs"), thus a broken IPv6 network does not block a request.

use std::time::Duration;

use reqwest::{Client, Response};
use tokio::sync::OnceCell;

use crate::tls::load_client_configuration;

/// For each request, from the start of the connection to the end of the
/// answer
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub(crate) const USER_AGENT: &str = concat!("sam-desktop-companion/", env!("CARGO_PKG_VERSION"));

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

impl HttpClient {
    /// Makes the client at the first request, because the read of the root
    /// certificates takes some time
    pub(crate) async fn get(&self) -> Result<&Client, HttpError> {
        self.client
            .get_or_try_init(|| async {
                let tls_configuration = load_client_configuration()
                    .await
                    .map_err(|_| HttpError::Client)?;
                // No redirects: SAM answers each request directly, and a
                // redirect must not send a token to a different address
                Client::builder()
                    .tls_backend_preconfigured(tls_configuration)
                    .redirect(reqwest::redirect::Policy::none())
                    .connect_timeout(CONNECT_TIMEOUT)
                    .timeout(REQUEST_TIMEOUT)
                    .user_agent(USER_AGENT)
                    .build()
                    .map_err(|_| HttpError::Client)
            })
            .await
    }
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
