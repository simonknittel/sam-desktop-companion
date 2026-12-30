//! The addresses of the services of SAM, and the requests to the authorization
//! server (see "OAuth design" of `docs/architecture/mcp-server.md` of SAM)

use std::fmt;
use std::time::Duration;

use reqwest::{Client, Response, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use url::Url;

use super::definitions::LoginDefinitions;
use super::pkce::AuthorizationSecrets;
use super::redirect::AuthorizationCode;
use crate::http::{HttpClient, HttpError, read_body};
use crate::settings::{SamAddress, parse_sam_url};

const MAXIMUM_METADATA_BYTES: usize = 64 * 1024;
const MAXIMUM_TOKEN_ANSWER_BYTES: usize = 16 * 1024;

/// An ES256 token of SAM has a few hundred characters (`MAX_TOKEN_LENGTH` of
/// the revocation of SAM)
const MAXIMUM_ACCESS_TOKEN_LENGTH: usize = 4_096;

/// `MAX_OPAQUE_TOKEN_LENGTH` of SAM
const MAXIMUM_REFRESH_TOKEN_LENGTH: usize = 512;

/// Far above the lifetime of an access token of SAM (1 hour)
const MAXIMUM_ACCESS_TOKEN_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

/// The OAuth error code of RFC 6749 and of SAM, while the Remote Control
/// Program is turned off or SAM cannot sign tokens
const TEMPORARILY_UNAVAILABLE: &str = "temporarily_unavailable";

/// The OAuth error code for a code or a refresh token that is not valid
const INVALID_GRANT: &str = "invalid_grant";

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SamRequestError {
    #[error("SAM is not reachable")]
    NotReachable,
    /// For example while the switch of the organization turned off the
    /// Remote Control Program
    #[error("SAM is temporarily unavailable")]
    TemporarilyUnavailable,
    #[error("the answer of SAM is not valid")]
    AnswerNotValid,
}

impl From<HttpError> for SamRequestError {
    fn from(error: HttpError) -> Self {
        match error {
            HttpError::Client | HttpError::Request => Self::NotReachable,
            HttpError::AnswerTooLarge => Self::AnswerNotValid,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TokenRequestError {
    /// The code or the refresh token is not valid, for example after a
    /// sign-out in SAM: the sign-in ended
    #[error("SAM refused the grant")]
    InvalidGrant,
    /// A different OAuth error, for example `invalid_request`
    #[error("SAM refused the token request")]
    Refused,
    #[error(transparent)]
    Request(#[from] SamRequestError),
}

/// The values of the OAuth client of the desktop companion for one SAM
/// address (decision 35 of the Remote Control Program)
#[derive(Clone, Debug)]
pub(crate) struct OAuthClient {
    client_id: String,
    scope: String,
    configuration_url: Url,
    authorization_server_metadata_path: String,
}

impl OAuthClient {
    pub fn new(address: &SamAddress, definitions: &LoginDefinitions) -> Self {
        Self {
            client_id: definitions.client_id.clone(),
            scope: definitions.scope.clone(),
            configuration_url: address.url_of_path(&definitions.configuration_path),
            authorization_server_metadata_path: definitions
                .authorization_server_metadata_path
                .clone(),
        }
    }
}

macro_rules! secret_text {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq)]
        pub(crate) struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "(..)"))
            }
        }
    };
}

pub(super) use secret_text;

secret_text!(
    /// Only in memory. Its `Debug` output does not contain the token.
    AccessToken
);

secret_text!(
    /// In the credential store of the operating system. Its `Debug` output
    /// does not contain the token.
    RefreshToken
);

impl AccessToken {
    /// The characters of a Bearer token (RFC 6750 section 2.1), which the
    /// connection token route of SAM accepts
    fn parse(text: String) -> Option<Self> {
        let value = text.trim_end_matches('=');
        let is_valid = (1..=MAXIMUM_ACCESS_TOKEN_LENGTH).contains(&text.len())
            && !value.is_empty()
            && value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
            });
        is_valid.then_some(Self(text))
    }
}

impl RefreshToken {
    pub fn parse(text: String) -> Option<Self> {
        let is_valid = (1..=MAXIMUM_REFRESH_TOKEN_LENGTH).contains(&text.len())
            && text.bytes().all(|byte| byte.is_ascii_graphic());
        is_valid.then_some(Self(text))
    }
}

/// The addresses of the authentication service and of the API service of SAM
#[derive(Clone, Debug)]
pub(crate) struct SamServices {
    pub issuer: String,
    /// The audience of the access tokens (RFC 8707)
    resource: String,
    pub connection_token_url: Url,
    authorization_endpoint: Url,
    token_endpoint: Url,
    revocation_endpoint: Url,
}

/// The public document of the SAM address. Ignores unknown fields.
#[derive(Debug, Deserialize)]
struct ConfigurationDocument {
    issuer: String,
    resource: String,
    connection_token_url: String,
}

/// RFC 8414
#[derive(Debug, Deserialize)]
struct AuthorizationServerMetadata {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    revocation_endpoint: String,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
}

#[derive(Deserialize)]
struct TokenAnswerBody {
    access_token: String,
    token_type: String,
    expires_in: u64,
    refresh_token: String,
    scope: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    error: String,
}

/// A successful answer of the token endpoint. SAM replaces the refresh token
/// at each refresh.
#[derive(Debug)]
pub(crate) struct TokenAnswer {
    pub access_token: AccessToken,
    pub refresh_token: RefreshToken,
    pub expires_in: Duration,
}

async fn get_json<Document: DeserializeOwned>(
    http: &Client,
    url: Url,
) -> Result<Document, SamRequestError> {
    // The path tells which document failed. It contains no personal data.
    let path = url.path().to_owned();
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|_| SamRequestError::NotReachable)?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::SERVICE_UNAVAILABLE => return Err(SamRequestError::TemporarilyUnavailable),
        status => {
            tracing::warn!(
                status = status.as_u16(),
                path,
                "SAM did not give a document"
            );
            return Err(SamRequestError::AnswerNotValid);
        }
    }
    let body = read_body(response, MAXIMUM_METADATA_BYTES).await?;
    serde_json::from_slice(&body).map_err(|_| {
        tracing::warn!(path, "the document of SAM is not valid");
        SamRequestError::AnswerNotValid
    })
}

fn parse_configuration_url(text: &str) -> Result<Url, SamRequestError> {
    parse_sam_url(text).map_err(|_| {
        tracing::warn!("a URL in the configuration of SAM is not permitted");
        SamRequestError::AnswerNotValid
    })
}

/// Reads the configuration from the SAM address, and then the endpoints from
/// the metadata of the issuer. The SAM address is the trust anchor: the program
/// sends a code or a token only to the origins of the issuer and of the
/// connection token URL in the configuration.
pub(crate) async fn discover(
    http: &HttpClient,
    client: &OAuthClient,
) -> Result<SamServices, SamRequestError> {
    let http = http.get().await?;
    let configuration: ConfigurationDocument =
        get_json(http, client.configuration_url.clone()).await?;
    let issuer_url = parse_configuration_url(&configuration.issuer)?;
    let resource = parse_configuration_url(&configuration.resource)?;
    let connection_token_url = parse_configuration_url(&configuration.connection_token_url)?;

    let mut metadata_url = issuer_url.clone();
    metadata_url.set_path(&format!(
        "{}{}",
        issuer_url.path().trim_end_matches('/'),
        client.authorization_server_metadata_path
    ));
    let metadata: AuthorizationServerMetadata = get_json(http, metadata_url).await?;

    let is_valid_issuer = metadata.issuer == configuration.issuer;
    // Without the field, the server does not support PKCE (RFC 8414)
    let supports_s256 = metadata
        .code_challenge_methods_supported
        .iter()
        .any(|method| method == "S256");
    if !is_valid_issuer || !supports_s256 {
        tracing::warn!(
            is_valid_issuer,
            supports_s256,
            "the metadata of the authentication service do not agree with the configuration of SAM"
        );
        return Err(SamRequestError::AnswerNotValid);
    }

    let parse_endpoint = |text: &str| {
        Url::parse(text)
            .ok()
            .filter(|url| url.origin() == issuer_url.origin())
            .ok_or_else(|| {
                tracing::warn!("an endpoint of the authentication service is not on the issuer");
                SamRequestError::AnswerNotValid
            })
    };
    Ok(SamServices {
        authorization_endpoint: parse_endpoint(&metadata.authorization_endpoint)?,
        token_endpoint: parse_endpoint(&metadata.token_endpoint)?,
        revocation_endpoint: parse_endpoint(&metadata.revocation_endpoint)?,
        issuer: configuration.issuer,
        resource: resource.into(),
        connection_token_url,
    })
}

/// The consent page of SAM for the system browser
pub(crate) fn create_authorization_url(
    services: &SamServices,
    client: &OAuthClient,
    redirect_uri: &str,
    secrets: &AuthorizationSecrets,
) -> Url {
    let mut url = services.authorization_endpoint.clone();
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &client.client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_challenge", &secrets.code_challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", &secrets.state)
        .append_pair("scope", &client.scope)
        .append_pair("resource", &services.resource);
    url
}

fn parse_token_answer(body: &[u8], client: &OAuthClient) -> Result<TokenAnswer, SamRequestError> {
    let not_valid = SamRequestError::AnswerNotValid;
    let answer: TokenAnswerBody = serde_json::from_slice(body).map_err(|_| not_valid)?;
    let has_scope = answer
        .scope
        .as_deref()
        .is_none_or(|scope| scope.split(' ').any(|scope| scope == client.scope));
    let expires_in = Duration::from_secs(answer.expires_in);
    if !answer.token_type.eq_ignore_ascii_case("Bearer")
        || !has_scope
        || expires_in.is_zero()
        || expires_in > MAXIMUM_ACCESS_TOKEN_LIFETIME
    {
        return Err(not_valid);
    }

    Ok(TokenAnswer {
        access_token: AccessToken::parse(answer.access_token).ok_or(not_valid)?,
        refresh_token: RefreshToken::parse(answer.refresh_token).ok_or(not_valid)?,
        expires_in,
    })
}

/// Never logs the body: it contains the tokens
async fn read_token_answer(
    response: Response,
    client: &OAuthClient,
) -> Result<TokenAnswer, TokenRequestError> {
    let status = response.status();
    let body = read_body(response, MAXIMUM_TOKEN_ANSWER_BYTES)
        .await
        .map_err(SamRequestError::from)?;
    if status == StatusCode::OK {
        return Ok(parse_token_answer(&body, client)?);
    }

    let error = serde_json::from_slice::<ErrorBody>(&body)
        .map(|body| body.error)
        .unwrap_or_default();
    if status == StatusCode::SERVICE_UNAVAILABLE || error == TEMPORARILY_UNAVAILABLE {
        return Err(SamRequestError::TemporarilyUnavailable.into());
    }
    if status.is_server_error() {
        return Err(SamRequestError::AnswerNotValid.into());
    }
    if error == INVALID_GRANT {
        return Err(TokenRequestError::InvalidGrant);
    }
    tracing::warn!(status = status.as_u16(), "SAM refused a token request");
    Err(TokenRequestError::Refused)
}

async fn request_tokens(
    http: &HttpClient,
    services: &SamServices,
    client: &OAuthClient,
    form: &[(&str, &str)],
) -> Result<TokenAnswer, TokenRequestError> {
    let response = http
        .get()
        .await
        .map_err(SamRequestError::from)?
        .post(services.token_endpoint.clone())
        .form(form)
        .send()
        .await
        .map_err(|_| SamRequestError::NotReachable)?;
    read_token_answer(response, client).await
}

pub(crate) async fn exchange_code(
    http: &HttpClient,
    services: &SamServices,
    client: &OAuthClient,
    code: &AuthorizationCode,
    code_verifier: &str,
    redirect_uri: &str,
) -> Result<TokenAnswer, TokenRequestError> {
    request_tokens(
        http,
        services,
        client,
        &[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect_uri),
            ("client_id", &client.client_id),
            ("code_verifier", code_verifier),
            ("resource", &services.resource),
        ],
    )
    .await
}

/// SAM replaces the refresh token. A second use of the old refresh token
/// revokes the sign-in.
pub(crate) async fn refresh(
    http: &HttpClient,
    services: &SamServices,
    client: &OAuthClient,
    refresh_token: &RefreshToken,
) -> Result<TokenAnswer, TokenRequestError> {
    request_tokens(
        http,
        services,
        client,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", &client.client_id),
            ("resource", &services.resource),
        ],
    )
    .await
}

/// RFC 7009: revokes the sign-in of the refresh token
pub(crate) async fn revoke(
    http: &HttpClient,
    services: &SamServices,
    client: &OAuthClient,
    refresh_token: &RefreshToken,
) -> Result<(), SamRequestError> {
    let response = http
        .get()
        .await?
        .post(services.revocation_endpoint.clone())
        .form(&[
            ("token", refresh_token.as_str()),
            ("token_type_hint", "refresh_token"),
            ("client_id", &client.client_id),
        ])
        .send()
        .await
        .map_err(|_| SamRequestError::NotReachable)?;
    match response.status() {
        StatusCode::OK => Ok(()),
        StatusCode::SERVICE_UNAVAILABLE => Err(SamRequestError::TemporarilyUnavailable),
        _ => Err(SamRequestError::AnswerNotValid),
    }
}
