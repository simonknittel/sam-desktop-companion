//! The values of the login in `shared/definitions/login.json` (decision 35 of
//! the Remote Control Program)

use std::net::Ipv4Addr;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use url::{Host, Url};

use crate::protocol::SharedDefinitionsError;

const LOGIN_FILE: &str = "login.json";
const LOGIN_JSON: &str = include_str!("../../../../shared/definitions/login.json");

#[derive(Clone, Debug, Deserialize)]
pub struct LoginDefinitions {
    /// Relative to the authentication service
    pub(super) authorization_server_metadata_path: String,
    /// The audience of the access tokens (RFC 8707). Relative to the API
    /// service.
    pub(super) resource_path: String,
    pub(super) scope: String,
    pub(super) client_id: String,
    #[serde(deserialize_with = "deserialize_redirect_uri")]
    pub(super) redirect_uri: LoopbackRedirectUri,
    /// Relative to the API service
    pub(super) connection_token_path: String,
}

impl LoginDefinitions {
    /// Reads the copy of the shared definitions that is compiled into the
    /// program
    pub fn load() -> Result<Self, SharedDefinitionsError> {
        serde_json::from_str(LOGIN_JSON)
            .map_err(|error| SharedDefinitionsError::new(LOGIN_FILE, error))
    }
}

/// An `http` URL on an IPv4 loopback address without a port, because the
/// listener can only bind an IP address
#[derive(Clone, Debug)]
pub(super) struct LoopbackRedirectUri {
    pub address: Ipv4Addr,
    url: Url,
}

impl LoopbackRedirectUri {
    fn parse(text: &str) -> Option<Self> {
        let url = Url::parse(text).ok()?;
        let Some(Host::Ipv4(address)) = url.host() else {
            return None;
        };
        let is_valid = url.scheme() == "http"
            && address.is_loopback()
            && url.port().is_none()
            && url.query().is_none()
            && url.fragment().is_none();
        is_valid.then_some(Self { address, url })
    }

    pub fn path(&self) -> &str {
        self.url.path()
    }

    /// The program adds the port of its listener (RFC 8252 section 7.3)
    pub fn with_port(&self, port: u16) -> String {
        let mut url = self.url.clone();
        // Fails only for a URL without a host
        let _ = url.set_port(Some(port));
        url.into()
    }
}

fn deserialize_redirect_uri<'de, Input: Deserializer<'de>>(
    input: Input,
) -> Result<LoopbackRedirectUri, Input::Error> {
    let text = String::deserialize(input)?;
    LoopbackRedirectUri::parse(&text).ok_or_else(|| {
        Input::Error::custom(
            "the redirect URI is not an http URL on an IPv4 loopback address without a port",
        )
    })
}
