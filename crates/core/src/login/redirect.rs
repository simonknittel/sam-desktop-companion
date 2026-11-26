//! The check of the redirect from the authorization server to the loopback
//! listener

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use subtle::ConstantTimeEq;

/// Longer than a code of SAM (43 characters)
const MAXIMUM_CODE_LENGTH: usize = 1_024;

/// Longer than each error code of RFC 6749
const MAXIMUM_ERROR_CODE_LENGTH: usize = 64;

/// The code of the redirect. Its `Debug` output does not contain the code.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct AuthorizationCode(String);

impl AuthorizationCode {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AuthorizationCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AuthorizationCode(..)")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AuthorizationError {
    #[error("the owner did not permit the access")]
    AccessDenied,
    /// An error code of RFC 6749 section 4.1.2.1, or `unknown` for a code
    /// that is not valid
    #[error("the authorization server refused the request: {0}")]
    Refused(String),
    /// RFC 9207: a redirect without the `iss` of SAM can come from a
    /// different authorization server (a mix-up attack)
    #[error("the redirect did not come from the authorization server of SAM")]
    IssuerNotValid,
    #[error("the redirect has no valid code")]
    NoValidCode,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RedirectCheck {
    /// Without the `state` of this login, for example an old link or a
    /// request of a different program. The listener waits for the next
    /// redirect.
    NotForThisLogin,
    /// The redirect of this login
    Finished(Result<AuthorizationCode, AuthorizationError>),
}

fn to_error_code(error: &str) -> String {
    let is_valid = (1..=MAXIMUM_ERROR_CODE_LENGTH).contains(&error.len())
        && error
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_');
    if is_valid {
        error.to_owned()
    } else {
        "unknown".to_owned()
    }
}

fn is_valid_code(code: &str) -> bool {
    (1..=MAXIMUM_CODE_LENGTH).contains(&code.len())
        && code.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Compares the `state` in constant time, because it is a secret of the
/// login
pub(crate) fn check_redirect(query: &str, expected_state: &str, issuer: &str) -> RedirectCheck {
    let mut parameters: HashMap<Cow<'_, str>, Cow<'_, str>> = HashMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        // A repeated parameter is not valid (RFC 6749 section 3.1)
        if parameters.insert(name, value).is_some() {
            return RedirectCheck::NotForThisLogin;
        }
    }

    let is_expected_state = parameters
        .get("state")
        .is_some_and(|state| bool::from(state.as_bytes().ct_eq(expected_state.as_bytes())));
    if !is_expected_state {
        return RedirectCheck::NotForThisLogin;
    }

    if parameters.get("iss").map(Cow::as_ref) != Some(issuer) {
        return RedirectCheck::Finished(Err(AuthorizationError::IssuerNotValid));
    }

    if let Some(error) = parameters.get("error") {
        let error = match error.as_ref() {
            "access_denied" => AuthorizationError::AccessDenied,
            error => AuthorizationError::Refused(to_error_code(error)),
        };
        return RedirectCheck::Finished(Err(error));
    }

    match parameters.get("code") {
        Some(code) if is_valid_code(code) => {
            RedirectCheck::Finished(Ok(AuthorizationCode(code.to_string())))
        }
        _ => RedirectCheck::Finished(Err(AuthorizationError::NoValidCode)),
    }
}
