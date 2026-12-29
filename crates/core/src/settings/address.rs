//! The SAM address of the program

use std::env::{self, VarError};
use std::fmt;

use url::{Host, Url};

/// The SAM address of the program when `SAM_BASE_URL` is not set. The build
/// sets it with the environment variable `SAM_DEFAULT_BASE_URL`. The value is
/// not in the repository.
pub const DEFAULT_BASE_URL: Option<&str> = option_env!("SAM_DEFAULT_BASE_URL");

/// The environment variable that changes the SAM address at run time, for
/// example to the local stack
const BASE_URL_VARIABLE: &str = "SAM_BASE_URL";

/// Far above the length of an origin
const MAXIMUM_BASE_URL_LENGTH: usize = 2_048;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SamAddressError {
    #[error("the program has no SAM address: set the environment variable {BASE_URL_VARIABLE}")]
    NotConfigured,
    #[error("the SAM address is not a valid URL")]
    NotValid,
    #[error("the SAM address must use https, or http for a loopback host")]
    SchemeNotPermitted,
    #[error("the SAM address must contain only the scheme, the host and the port")]
    UnexpectedParts,
}

/// The origin of SAM: https, or http for a loopback host (the local stack).
/// It is not secret, thus `Debug` and `Display` show it.
#[derive(Clone, PartialEq, Eq)]
pub struct SamAddress {
    /// With the path `/`
    url: Url,
    folder_name: String,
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

/// The rules of the SAM address and of each URL that SAM gives to the program:
/// `https`, or `http` for a loopback host, and no credentials, query or
/// fragment
pub(crate) fn parse_sam_url(text: &str) -> Result<Url, SamAddressError> {
    let url = Url::parse(text).map_err(|_| SamAddressError::NotValid)?;
    if !url.username().is_empty()
        || url.password().is_some()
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
    Ok(url)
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
    pub fn parse(text: &str) -> Result<Self, SamAddressError> {
        if text.len() > MAXIMUM_BASE_URL_LENGTH {
            return Err(SamAddressError::NotValid);
        }
        let url = parse_sam_url(text.trim())?;
        if url.path() != "/" {
            return Err(SamAddressError::UnexpectedParts);
        }

        let host_part = match url.host().ok_or(SamAddressError::NotValid)? {
            Host::Domain(domain) => to_folder_name_part(domain),
            Host::Ipv4(address) => address.to_string(),
            Host::Ipv6(address) => to_folder_name_part(&address.to_string()),
        };
        let port = url
            .port_or_known_default()
            .ok_or(SamAddressError::NotValid)?;
        let folder_name = format!("{}_{host_part}_{port}", url.scheme());

        Ok(Self { url, folder_name })
    }

    /// `SAM_BASE_URL`, else [`DEFAULT_BASE_URL`]. An empty variable counts as
    /// not set.
    pub fn from_environment() -> Result<Self, SamAddressError> {
        match env::var(BASE_URL_VARIABLE) {
            Ok(text) if !text.trim().is_empty() => Self::parse(&text),
            Ok(_) | Err(VarError::NotPresent) => DEFAULT_BASE_URL
                .ok_or(SamAddressError::NotConfigured)
                .and_then(Self::parse),
            Err(VarError::NotUnicode(_)) => Err(SamAddressError::NotValid),
        }
    }

    /// The address without the trailing slash
    pub fn origin(&self) -> &str {
        self.url.as_str().trim_end_matches('/')
    }

    /// The URL of an absolute path of SAM, like `new URL(path, baseUrl)` of
    /// SAM
    pub(crate) fn url_of_path(&self, path: &str) -> Url {
        let mut url = self.url.clone();
        url.set_path(path);
        url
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
        write!(formatter, "SamAddress({})", self.origin())
    }
}
