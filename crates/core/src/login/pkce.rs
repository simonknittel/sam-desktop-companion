//! PKCE with `S256` (RFC 7636) and the `state` of an authorization request

use std::fmt;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

/// 32 random bytes give 43 characters of base64url: the minimum length of a
/// code verifier (RFC 7636 section 4.1) and 256 random bits
const RANDOM_BYTE_COUNT: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the random generator of the operating system is not available")]
pub(crate) struct RandomNotAvailableError;

fn create_random_text() -> Result<String, RandomNotAvailableError> {
    let mut bytes = [0_u8; RANDOM_BYTE_COUNT];
    getrandom::fill(&mut bytes).map_err(|_| RandomNotAvailableError)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn create_code_challenge(code_verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(code_verifier.as_bytes()))
}

/// The secret values of one login. Its `Debug` output does not contain them.
pub(crate) struct AuthorizationSecrets {
    pub code_verifier: String,
    pub code_challenge: String,
    pub state: String,
}

impl AuthorizationSecrets {
    pub fn create() -> Result<Self, RandomNotAvailableError> {
        let code_verifier = create_random_text()?;
        Ok(Self {
            code_challenge: create_code_challenge(&code_verifier),
            code_verifier,
            state: create_random_text()?,
        })
    }
}

impl fmt::Debug for AuthorizationSecrets {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AuthorizationSecrets(..)")
    }
}
