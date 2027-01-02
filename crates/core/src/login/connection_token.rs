//! The connection tokens of the runtime from the route of SAM, with the
//! access token of the sign-in (see "Connection and tokens" of the concept)

use std::sync::Arc;

use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;
use serde::{Deserialize, Serialize};
use url::Url;

use super::oauth::{AccessToken, ErrorBody};
use super::session::{AccessTokenError, IdentityCheck, LoginInner};
use crate::channel::{ConnectionTokenError, ConnectionTokenGrant, ConnectionTokenSource, RelayUrl};
use crate::http::{describe_error, read_body};
use crate::protocol::{CitizenId, ConnectionToken, RuntimeId};

const MAXIMUM_ANSWER_BYTES: usize = 16 * 1024;

/// The error code of the route for a user without access
const FORBIDDEN: &str = "forbidden";

/// The citizen of the sign-in: the local access layer and the check of a
/// changed citizen need the citizen id
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedInIdentity {
    pub citizen_id: CitizenId,
}

/// Why the citizen of the sign-in is not known. The variants have the
/// meaning of the same variants of [`ConnectionTokenError`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("the app refused the connection token")]
    AccessDenied,
    #[error("the login ended")]
    SessionEnded,
    #[error("the connection token is not available now")]
    Temporary,
}

impl From<IdentityError> for ConnectionTokenError {
    fn from(error: IdentityError) -> Self {
        match error {
            IdentityError::AccessDenied => Self::AccessDenied,
            IdentityError::SessionEnded => Self::SessionEnded,
            IdentityError::Temporary => Self::Temporary,
        }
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
    relay_url: Option<String>,
    citizen_id: String,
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

/// A proxy in front of SAM can also answer with 403, for example while it
/// restarts. Only the error code of the route shows that the user has no access.
fn is_refusal_of_sam(body: &[u8]) -> bool {
    serde_json::from_slice::<ErrorBody>(body).is_ok_and(|body| body.error == FORBIDDEN)
}

fn parse_answer(body: &[u8]) -> Option<AcceptedAnswer> {
    let answer: ConnectionTokenAnswer = serde_json::from_slice(body).ok()?;
    let token = ConnectionToken::parse(&answer.token).ok()?;
    let relay_url = match &answer.relay_url {
        Some(relay_url) => Some(RelayUrl::parse(relay_url).ok()?),
        None => None,
    };
    let citizen_id = CitizenId::parse(&answer.citizen_id).ok()?;

    Some(AcceptedAnswer {
        grant: relay_url.map(|relay_url| ConnectionTokenGrant { token, relay_url }),
        identity: SignedInIdentity { citizen_id },
    })
}

fn to_identity_error(error: AccessTokenError) -> IdentityError {
    match error {
        AccessTokenError::NotSignedIn => IdentityError::SessionEnded,
        AccessTokenError::Temporary => IdentityError::Temporary,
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
    pub(super) fn new(inner: Arc<LoginInner>, url: Url, runtime_id: RuntimeId) -> Self {
        Self {
            inner,
            url,
            runtime_id,
        }
    }

    /// The citizen of the sign-in, for the start of the runtime: the local
    /// access layer needs the citizen id before the channel connects. It also
    /// gives the citizen when the app has no relay service.
    pub async fn request_identity(&self) -> Result<SignedInIdentity, IdentityError> {
        Ok(self.request().await?.identity)
    }

    async fn request(&self) -> Result<AcceptedAnswer, IdentityError> {
        let access_token = self
            .inner
            .get_access_token(None)
            .await
            .map_err(to_identity_error)?;
        let answer = match self.post(&access_token).await? {
            RouteAnswer::Accepted(answer) => answer,
            RouteAnswer::AccessTokenRefused => {
                let renewed_access_token = self
                    .inner
                    .get_access_token(Some(access_token))
                    .await
                    .map_err(to_identity_error)?;
                match self.post(&renewed_access_token).await? {
                    RouteAnswer::Accepted(answer) => answer,
                    RouteAnswer::AccessTokenRefused => {
                        tracing::info!("SAM refused a new access token: the sign-in ended");
                        self.inner.end_refused_session(renewed_access_token).await;
                        return Err(IdentityError::SessionEnded);
                    }
                }
            }
        };

        match self.inner.check_identity(answer.identity.clone()) {
            IdentityCheck::Accepted => Ok(answer),
            IdentityCheck::NotSignedIn => Err(IdentityError::SessionEnded),
            IdentityCheck::CitizenChanged => {
                tracing::info!("the citizen of the sign-in changed");
                Err(IdentityError::AccessDenied)
            }
        }
    }

    async fn post(&self, access_token: &AccessToken) -> Result<RouteAnswer, IdentityError> {
        let body = serde_json::to_vec(&ConnectionTokenRequest {
            runtime_id: &self.runtime_id,
        })
        .map_err(|_| IdentityError::Temporary)?;
        let response = self
            .inner
            .http
            .get()
            .await
            .map_err(|_| IdentityError::Temporary)?
            .post(self.url.clone())
            .bearer_auth(access_token.as_str())
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|error| {
                tracing::info!(reason = describe_error(error), "SAM is not reachable");
                IdentityError::Temporary
            })?;

        let status = response.status();
        if status == StatusCode::UNAUTHORIZED {
            return Ok(RouteAnswer::AccessTokenRefused);
        }

        let body = read_body(response, MAXIMUM_ANSWER_BYTES)
            .await
            .map_err(|_| IdentityError::Temporary)?;
        if status == StatusCode::FORBIDDEN && is_refusal_of_sam(&body) {
            return Err(IdentityError::AccessDenied);
        }
        // 400 (a request that is not valid), 409 and 503 are temporary
        if status != StatusCode::OK {
            tracing::info!(
                status = status.as_u16(),
                "the connection token route refused the request"
            );
            return Err(IdentityError::Temporary);
        }

        parse_answer(&body)
            .map(RouteAnswer::Accepted)
            .ok_or_else(|| {
                tracing::warn!("the answer of the connection token route is not valid");
                IdentityError::Temporary
            })
    }
}

impl ConnectionTokenSource for HttpConnectionTokenSource {
    async fn request_connection_token(&self) -> Result<ConnectionTokenGrant, ConnectionTokenError> {
        self.request()
            .await
            .map_err(ConnectionTokenError::from)?
            .grant
            .ok_or(ConnectionTokenError::NoRelay)
    }
}
