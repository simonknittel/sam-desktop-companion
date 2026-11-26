//! The connection tokens of the runtime from the route of SAM, with the
//! access token of the sign-in (see "Connection and tokens" of the concept)

use std::fmt;
use std::sync::Arc;

use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use url::Url;

use super::oauth::AccessToken;
use super::session::{AccessTokenError, IdentityCheck, LoginInner};
use crate::channel::{ConnectionTokenError, ConnectionTokenGrant, ConnectionTokenSource, RelayUrl};
use crate::http::read_body;
use crate::protocol::{ConnectionToken, IsoDateTime, RuntimeId};
use crate::settings::SamAddress;

const CONNECTION_TOKEN_PATH: &str = "/api/remote-control-program/connection-token";

const MAXIMUM_ANSWER_BYTES: usize = 16 * 1024;

/// The limit of the local access layer and of the browser runtime
const MAXIMUM_CITIZEN_ID_LENGTH: usize = 100;

/// Far above the length of a handle of Star Citizen
const MAXIMUM_HANDLE_LENGTH: usize = 100;

/// The citizen of the sign-in. The local access layer needs the citizen id,
/// and the tab "Konto" shows the handle. Its `Debug` output does not contain
/// the values, because a handle must not go into the diagnostics log.
#[derive(Clone, PartialEq, Eq)]
pub struct SignedInIdentity {
    pub citizen_id: String,
    pub handle: String,
}

impl fmt::Debug for SignedInIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SignedInIdentity(..)")
    }
}

#[derive(Serialize)]
struct ConnectionTokenRequest<'a> {
    runtime_id: &'a RuntimeId,
}

/// Ignores unknown fields
#[derive(Deserialize)]
struct ConnectionTokenAnswer {
    token: String,
    expires_at: String,
    relay_url: Option<String>,
    citizen_id: String,
    handle: String,
}

struct AcceptedAnswer {
    /// `None`: the app has no relay service
    grant: Option<ConnectionTokenGrant>,
    identity: SignedInIdentity,
}

enum RouteAnswer {
    Accepted(AcceptedAnswer),
    /// 401: the access token expired, or the sign-in was revoked
    AccessTokenRefused,
}

fn is_valid_citizen_id(citizen_id: &str) -> bool {
    (1..=MAXIMUM_CITIZEN_ID_LENGTH).contains(&citizen_id.len())
        && citizen_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn is_valid_handle(handle: &str) -> bool {
    (1..=MAXIMUM_HANDLE_LENGTH).contains(&handle.chars().count())
        && !handle.chars().any(char::is_control)
}

fn parse_answer(body: &[u8]) -> Option<AcceptedAnswer> {
    let answer: ConnectionTokenAnswer = serde_json::from_slice(body).ok()?;
    IsoDateTime::parse(&answer.expires_at).ok()?;
    let token = ConnectionToken::parse(&answer.token).ok()?;
    let relay_url = match &answer.relay_url {
        Some(relay_url) => Some(RelayUrl::parse(relay_url).ok()?),
        None => None,
    };
    if !is_valid_citizen_id(&answer.citizen_id) || !is_valid_handle(&answer.handle) {
        return None;
    }

    Some(AcceptedAnswer {
        grant: relay_url.map(|relay_url| ConnectionTokenGrant { token, relay_url }),
        identity: SignedInIdentity {
            citizen_id: answer.citizen_id,
            handle: answer.handle,
        },
    })
}

fn to_connection_token_error(error: AccessTokenError) -> ConnectionTokenError {
    match error {
        AccessTokenError::NotSignedIn => ConnectionTokenError::SessionEnded,
        AccessTokenError::Temporary => ConnectionTokenError::Temporary,
    }
}

/// Gets the connection tokens with the access token of the sign-in. It
/// refreshes the access token when it expires, and once after SAM refused it.
///
/// It accepts only the citizen of the first answer of the sign-in. When the
/// citizen of the user changes, it gives `AccessDenied` and changes
/// `identity` of the login state: then the runtime must start again with the
/// local access layer of the new citizen.
#[derive(Clone)]
pub struct HttpConnectionTokenSource {
    inner: Arc<LoginInner>,
    url: Url,
    runtime_id: RuntimeId,
}

impl HttpConnectionTokenSource {
    pub(super) fn new(inner: Arc<LoginInner>, address: &SamAddress, runtime_id: RuntimeId) -> Self {
        Self {
            inner,
            url: address.url_of_path(CONNECTION_TOKEN_PATH),
            runtime_id,
        }
    }

    /// The citizen of the sign-in, for the start of the runtime: the local
    /// access layer needs the citizen id before the channel connects. It also
    /// gives the citizen when the app has no relay service.
    pub async fn request_identity(&self) -> Result<SignedInIdentity, ConnectionTokenError> {
        Ok(self.request().await?.identity)
    }

    async fn request(&self) -> Result<AcceptedAnswer, ConnectionTokenError> {
        let access_token = self
            .inner
            .get_access_token(None)
            .await
            .map_err(to_connection_token_error)?;
        let answer = match self.post(&access_token).await? {
            RouteAnswer::Accepted(answer) => answer,
            RouteAnswer::AccessTokenRefused => {
                let renewed_access_token = self
                    .inner
                    .get_access_token(Some(access_token))
                    .await
                    .map_err(to_connection_token_error)?;
                match self.post(&renewed_access_token).await? {
                    RouteAnswer::Accepted(answer) => answer,
                    RouteAnswer::AccessTokenRefused => {
                        tracing::info!("SAM refused a new access token: the sign-in ended");
                        self.inner.end_refused_session(renewed_access_token).await;
                        return Err(ConnectionTokenError::SessionEnded);
                    }
                }
            }
        };

        match self.inner.check_identity(answer.identity.clone()) {
            IdentityCheck::Accepted => Ok(answer),
            IdentityCheck::NotSignedIn => Err(ConnectionTokenError::SessionEnded),
            IdentityCheck::CitizenChanged => {
                tracing::info!("the citizen of the sign-in changed");
                Err(ConnectionTokenError::AccessDenied)
            }
        }
    }

    async fn post(&self, access_token: &AccessToken) -> Result<RouteAnswer, ConnectionTokenError> {
        let body = serde_json::to_vec(&ConnectionTokenRequest {
            runtime_id: &self.runtime_id,
        })
        .map_err(|_| ConnectionTokenError::Temporary)?;
        let response = self
            .inner
            .http
            .get()
            .await
            .map_err(|_| ConnectionTokenError::Temporary)?
            .post(self.url.clone())
            .bearer_auth(access_token.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|_| ConnectionTokenError::Temporary)?;

        // 400 (a request that is not valid), 409 and 503 are temporary
        let status = response.status();
        match status {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Ok(RouteAnswer::AccessTokenRefused),
            StatusCode::FORBIDDEN => return Err(ConnectionTokenError::AccessDenied),
            _ => {
                tracing::info!(
                    status = status.as_u16(),
                    "the connection token route refused the request"
                );
                return Err(ConnectionTokenError::Temporary);
            }
        }

        let body = read_body(response, MAXIMUM_ANSWER_BYTES)
            .await
            .map_err(|_| ConnectionTokenError::Temporary)?;
        parse_answer(&body)
            .map(RouteAnswer::Accepted)
            .ok_or_else(|| {
                tracing::warn!("the answer of the connection token route is not valid");
                ConnectionTokenError::Temporary
            })
    }
}

impl ConnectionTokenSource for HttpConnectionTokenSource {
    async fn request_connection_token(&self) -> Result<ConnectionTokenGrant, ConnectionTokenError> {
        self.request()
            .await?
            .grant
            .ok_or(ConnectionTokenError::NoRelay)
    }
}
