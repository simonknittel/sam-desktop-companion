//! The SAM address of the program

use std::env::{self, VarError};
use std::fmt;

use url::{Host, Url};

/// The URLs of SAM, of the authentication service and of the API service
pub type SamUrls = [Option<String>; 3];

/// The build sets the URLs with these environment variables. The values are not
/// in the repository.
const BUILD_URLS: [Option<&str>; 3] = [
    option_env!("SAM_DEFAULT_BASE_URL"),
    option_env!("SAM_DEFAULT_AUTH_URL"),
    option_env!("SAM_DEFAULT_API_URL"),
];

/// The environment variables that change the URLs at run time, for example to
/// the local stack
const URL_VARIABLES: [&str; 3] = ["SAM_BASE_URL", "SAM_AUTH_URL", "SAM_API_URL"];

/// Far above the length of an origin
const MAXIMUM_BASE_URL_LENGTH: usize = 2_048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SamAddressError {
    #[error("the program has no SAM address: set the environment variables {URL_VARIABLES:?}")]
    NotConfigured,
    #[error("the program needs all three URLs of SAM from the same source, or none of them")]
    NotComplete,
    #[error("the SAM address is not a valid URL")]
    NotValid,
    #[error("the SAM address must use https, or http for a loopback host")]
    SchemeNotPermitted,
    #[error("the SAM address must contain only the scheme, the host and the port")]
    UnexpectedParts,
}

/// The origin of SAM: https, or http for a loopback host (the local stack).
/// It is not secret, thus `Debug` and `Display` show it. It also has the
/// origins of the two services that the program calls.
#[derive(Clone, PartialEq, Eq)]
pub struct SamAddress {
    /// With the path `/`
    url: Url,
    auth_url: Url,
    api_url: Url,
    folder_name: String,
}

fn to_origin_text(url: &Url) -> &str {
    url.as_str().trim_end_matches('/')
}

fn read_url_variable(name: &str) -> Result<Option<String>, SamAddressError> {
    match env::var(name) {
        Ok(text) if !text.trim().is_empty() => Ok(Some(text)),
        Ok(_) | Err(VarError::NotPresent) => Ok(None),
        Err(VarError::NotUnicode(_)) => Err(SamAddressError::NotValid),
    }
}

/// The SAM address and the relay URL permit `http` and `ws` only for a
/// loopback host (the local stack). A domain of `url` is in lowercase
/// letters.
pub(crate) fn is_loopback_host<Text: AsRef<str>>(host: &Host<Text>) -> bool {
    match host {
        Host::Domain(domain) => domain.as_ref() == "localhost",
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

/// Only lowercase ASCII letters, digits, `.` and `-`. A domain of the `url`
/// crate is already in lowercase letters and in Punycode.
fn to_folder_name_part(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            'a'..='z' | '0'..='9' | '.' | '-' => character,
            'A'..='Z' => character.to_ascii_lowercase(),
            _ => '-',
        })
        .collect()
}

impl SamAddress {
    /// One host is SAM and its services, until `with_services()`
    pub fn parse(text: &str) -> Result<Self, SamAddressError> {
        if text.len() > MAXIMUM_BASE_URL_LENGTH {
            return Err(SamAddressError::NotValid);
        }
        let url = Url::parse(text.trim()).map_err(|_| SamAddressError::NotValid)?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.path() != "/"
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(SamAddressError::UnexpectedParts);
        }

        let host = url.host().ok_or(SamAddressError::NotValid)?;
        let is_permitted = match url.scheme() {
            "https" => true,
            "http" => is_loopback_host(&host),
            _ => false,
        };
        if !is_permitted {
            return Err(SamAddressError::SchemeNotPermitted);
        }

        let host_part = match host {
            Host::Domain(domain) => to_folder_name_part(domain),
            Host::Ipv4(address) => address.to_string(),
            Host::Ipv6(address) => to_folder_name_part(&address.to_string()),
        };
        let port = url
            .port_or_known_default()
            .ok_or(SamAddressError::NotValid)?;
        let folder_name = format!("{}_{host_part}_{port}", url.scheme());

        Ok(Self {
            auth_url: url.clone(),
            api_url: url.clone(),
            url,
            folder_name,
        })
    }

    pub fn with_services(self, auth: &str, api: &str) -> Result<Self, SamAddressError> {
        Ok(Self {
            auth_url: Self::parse(auth)?.url,
            api_url: Self::parse(api)?.url,
            ..self
        })
    }

    fn from_urls(urls: &SamUrls) -> Result<Option<Self>, SamAddressError> {
        match urls {
            [None, None, None] => Ok(None),
            [Some(base), Some(auth), Some(api)] => {
                Self::parse(base)?.with_services(auth, api).map(Some)
            }
            _ => Err(SamAddressError::NotComplete),
        }
    }

    /// None when the build did not set the URLs
    pub fn of_build() -> Result<Option<Self>, SamAddressError> {
        Self::from_urls(&BUILD_URLS.map(|url| url.map(str::to_owned)))
    }

    /// The URLs of the command line, else of the environment, else of the
    /// build. All three come from the same source, thus a local SAM never gets
    /// a sign-in of production. An empty variable counts as not set.
    pub fn resolve(arguments: &SamUrls) -> Result<Self, SamAddressError> {
        if let Some(address) = Self::from_urls(arguments)? {
            return Ok(address);
        }
        let [base, auth, api] = URL_VARIABLES.map(read_url_variable);
        if let Some(address) = Self::from_urls(&[base?, auth?, api?])? {
            return Ok(address);
        }
        Self::of_build()?.ok_or(SamAddressError::NotConfigured)
    }

    /// The address without the trailing slash
    pub fn origin(&self) -> &str {
        to_origin_text(&self.url)
    }

    /// The `issuer` of the access tokens
    pub(crate) fn issuer(&self) -> &str {
        to_origin_text(&self.auth_url)
    }

    /// In the sequence of [`SamUrls`]
    pub fn urls(&self) -> [&str; 3] {
        [&self.url, &self.auth_url, &self.api_url].map(to_origin_text)
    }

    pub(crate) fn auth_url_of_path(&self, path: &str) -> Url {
        let mut url = self.auth_url.clone();
        url.set_path(path);
        url
    }

    pub(crate) fn api_url_of_path(&self, path: &str) -> Url {
        let mut url = self.api_url.clone();
        url.set_path(path);
        url
    }

    /// The URL has the scheme, the host and the port of the authentication
    /// service
    pub(crate) fn is_auth_url(&self, url: &Url) -> bool {
        url.origin() == self.auth_url.origin()
    }

    /// The name of the settings folder of this address: from the scheme, the
    /// host and the port, thus two addresses never share a folder
    pub fn folder_name(&self) -> &str {
        &self.folder_name
    }
}

impl fmt::Display for SamAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.origin())
    }
}

impl fmt::Debug for SamAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SamAddress({})", self.urls().join(", "))
    }
}
