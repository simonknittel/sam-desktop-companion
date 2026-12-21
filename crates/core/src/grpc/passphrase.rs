//! The passphrase of Game Telemetry. The game shows it in its settings
//! ("Game Telemetry Passphrase"), and each call of the gRPC interface must
//! send it in the metadata `authorization: Bearer <passphrase>` (see
//! "Passphrase" in `docs/architecture/remote-control-program/grpc-interface.md`
//! of SAM). Do not write it into a log.

use std::fmt;
use std::sync::Arc;

use http::HeaderValue;

/// The game accepts a passphrase of up to 128 printable ASCII characters
/// (`server.game.telemetry.passphrase` of the official documentation)
const MAXIMUM_PASSPHRASE_LENGTH: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PassphraseNotValidError {
    #[error("the passphrase is empty")]
    Empty,
    #[error("the passphrase has more than {MAXIMUM_PASSPHRASE_LENGTH} characters")]
    TooLong,
    /// The game accepts only printable ASCII characters: the visible
    /// characters and the space
    #[error("the passphrase has a character that the game does not accept")]
    Character,
}

/// A passphrase with a valid format. Its `Debug` output does not contain the
/// passphrase. The same value for each copy.
#[derive(Clone, PartialEq, Eq)]
pub struct GameTelemetryPassphrase {
    text: Arc<str>,
    /// `Bearer <passphrase>`. HTTP/2 does not compress a sensitive value
    /// into its header table.
    authorization: HeaderValue,
}

impl GameTelemetryPassphrase {
    /// Removes the spaces and the line breaks around the text, for example
    /// of a copy with a line break
    pub fn parse(text: &str) -> Result<Self, PassphraseNotValidError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(PassphraseNotValidError::Empty);
        }
        if text.chars().count() > MAXIMUM_PASSPHRASE_LENGTH {
            return Err(PassphraseNotValidError::TooLong);
        }
        if !text
            .bytes()
            .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        {
            return Err(PassphraseNotValidError::Character);
        }
        let mut authorization = HeaderValue::from_str(&format!("Bearer {text}"))
            .map_err(|_| PassphraseNotValidError::Character)?;
        authorization.set_sensitive(true);
        Ok(Self {
            text: Arc::from(text),
            authorization,
        })
    }

    /// For the credential store only
    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub(crate) fn authorization_value(&self) -> HeaderValue {
        self.authorization.clone()
    }
}

impl fmt::Debug for GameTelemetryPassphrase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("GameTelemetryPassphrase(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::{GameTelemetryPassphrase, PassphraseNotValidError};

    #[test]
    fn takes_the_copy_of_the_game_without_the_spaces_around_it() {
        let passphrase = GameTelemetryPassphrase::parse(" amber-falcon-river\r\n").unwrap();
        assert_eq!(passphrase.as_str(), "amber-falcon-river");
        assert_eq!(
            passphrase.authorization_value(),
            "Bearer amber-falcon-river"
        );
        assert!(passphrase.authorization_value().is_sensitive());
        assert_eq!(format!("{passphrase:?}"), "GameTelemetryPassphrase(..)");
    }

    #[test]
    fn refuses_an_empty_passphrase_a_long_one_and_one_with_a_line_break() {
        assert_eq!(
            GameTelemetryPassphrase::parse("  "),
            Err(PassphraseNotValidError::Empty)
        );
        assert_eq!(
            GameTelemetryPassphrase::parse(&"a".repeat(129)),
            Err(PassphraseNotValidError::TooLong)
        );
        assert!(GameTelemetryPassphrase::parse(&"a".repeat(128)).is_ok());
        assert_eq!(
            GameTelemetryPassphrase::parse("amber\nfalcon"),
            Err(PassphraseNotValidError::Character)
        );
        assert_eq!(
            GameTelemetryPassphrase::parse("grün"),
            Err(PassphraseNotValidError::Character)
        );
        assert!(GameTelemetryPassphrase::parse("my own passphrase!").is_ok());
    }
}
