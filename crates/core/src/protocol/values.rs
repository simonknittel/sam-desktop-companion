//! The texts of the protocol with a fixed format, and their checks. Each
//! check gives the same result as the Zod schema of `protocol.ts`.

use std::fmt;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the value is not a valid {0}")]
pub struct ValueNotValidError(pub(crate) &'static str);

/// An ES256 token of SAM has approximately 600 characters (see `protocol.ts`)
pub(super) const MAXIMUM_TOKEN_LENGTH: usize = 4_096;

pub(super) const MAXIMUM_RUNTIME_VERSION_LENGTH: usize = 64;

const MAXIMUM_CITIZEN_ID_LENGTH: usize = 100;

/// The groups of hexadecimal digits of a UUID
const UUID_GROUP_LENGTHS: [usize; 5] = [8, 4, 4, 4, 12];

/// The position of the version digit and of the variant digit in a UUID
const UUID_VERSION_POSITION: usize = 14;
const UUID_VARIANT_POSITION: usize = 19;

const NIL_UUID: &str = "00000000-0000-0000-0000-000000000000";
const MAX_UUID: &str = "ffffffff-ffff-ffff-ffff-ffffffffffff";

/// The length of the hexadecimal SHA-256 hash of a feed entry
const FEED_ENTRY_KEY_LENGTH: usize = 64;

/// The length of a text in UTF-16 code units. Zod counts the length of a
/// string in these units (`length` of a JavaScript string).
pub(crate) fn utf16_length(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

pub(crate) fn is_lowercase_hexadecimal_digit(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

fn has_uuid_layout(text: &str, is_digit: fn(u8) -> bool) -> bool {
    let mut groups = text.split('-');
    let has_groups = UUID_GROUP_LENGTHS.iter().all(|length| {
        groups
            .next()
            .is_some_and(|group| group.len() == *length && group.bytes().all(is_digit))
    });
    has_groups && groups.next().is_none()
}

/// `z.uuid()`: the versions 1 to 8 with the variant of RFC 9562 in uppercase
/// or lowercase letters, the nil UUID, and the max UUID in lowercase letters
fn is_uuid(text: &str) -> bool {
    if text == NIL_UUID || text == MAX_UUID {
        return true;
    }

    let bytes = text.as_bytes();
    has_uuid_layout(text, |byte| byte.is_ascii_hexdigit())
        && matches!(bytes.get(UUID_VERSION_POSITION), Some(b'1'..=b'8'))
        && matches!(
            bytes.get(UUID_VARIANT_POSITION),
            Some(b'8' | b'9' | b'a' | b'b' | b'A' | b'B')
        )
}

/// A UUID in lowercase letters, without a check of the version
fn is_runtime_id(text: &str) -> bool {
    has_uuid_layout(text, is_lowercase_hexadecimal_digit)
}

/// Like the browser runtime: the file name of the local access layer
/// contains the citizen id
fn is_citizen_id(text: &str) -> bool {
    (1..=MAXIMUM_CITIZEN_ID_LENGTH).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn is_runtime_version(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAXIMUM_RUNTIME_VERSION_LENGTH
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'+' | b'-'))
}

fn is_connection_token(text: &str) -> bool {
    (1..=MAXIMUM_TOKEN_LENGTH).contains(&utf16_length(text))
}

fn is_feed_entry_key(text: &str) -> bool {
    text.len() == FEED_ENTRY_KEY_LENGTH && text.bytes().all(is_lowercase_hexadecimal_digit)
}

/// The number of a text of ASCII digits with the given length
fn parse_digits(text: &str, length: usize) -> Option<u32> {
    if text.len() != length || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The leap years of the Gregorian calendar, as in the expression of Zod
fn is_leap_year(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

fn get_days_in_month(year: u32, month: u32) -> u32 {
    match month {
        2 if is_leap_year(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `YYYY-MM-DD` with a day that exists
fn is_date(text: &str) -> bool {
    let mut parts = text.split('-');
    let (Some(year), Some(month), Some(day), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let (Some(year), Some(month), Some(day)) = (
        parse_digits(year, 4),
        parse_digits(month, 2),
        parse_digits(day, 2),
    ) else {
        return false;
    };

    (1..=12).contains(&month) && (1..=get_days_in_month(year, month)).contains(&day)
}

/// `HH:MM:SS` with optional fractional seconds of one or more digits
fn is_time(text: &str) -> bool {
    let (clock, fraction) = match text.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (text, None),
    };
    if let Some(fraction) = fraction
        && (fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return false;
    }

    let mut parts = clock.split(':');
    let (Some(hour), Some(minute), Some(second), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    matches!(
        (
            parse_digits(hour, 2),
            parse_digits(minute, 2),
            parse_digits(second, 2),
        ),
        (Some(0..=23), Some(0..=59), Some(0..=59))
    )
}

/// `z.iso.datetime()`: a date and a time in UTC with `Z`, without an offset
fn is_iso_date_time(text: &str) -> bool {
    text.strip_suffix('Z')
        .and_then(|text| text.split_once('T'))
        .is_some_and(|(date, time)| is_date(date) && is_time(time))
}

macro_rules! checked_text {
    ($(#[$meta:meta])* $name:ident, $description:literal, $is_valid:expr) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn parse(text: &str) -> Result<Self, ValueNotValidError> {
                let is_valid: fn(&str) -> bool = $is_valid;
                if is_valid(text) {
                    Ok(Self(text.to_owned()))
                } else {
                    Err(ValueNotValidError($description))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

checked_text!(
    /// The id of a message: a UUID (`z.uuid()`)
    #[derive(Debug)]
    MessageId,
    "message id",
    is_uuid
);

impl MessageId {
    /// A new random UUID (version 4) in lowercase letters
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

checked_text!(
    /// The id that a runtime makes once and keeps: a UUID in lowercase
    /// letters, because the database compares the text
    #[derive(Debug)]
    RuntimeId,
    "runtime id",
    is_runtime_id
);

impl RuntimeId {
    /// A new random UUID (version 4) in lowercase letters
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

checked_text!(
    /// The id of one call of `TelemetryStream` of the game
    #[derive(Debug)]
    GrpcStreamId,
    "stream id",
    is_uuid
);

impl GrpcStreamId {
    /// A new random UUID (version 4) in lowercase letters
    pub fn generate() -> Self {
        Self(Uuid::new_v4().to_string())
    }
}

checked_text!(
    /// The id of a citizen of SAM: 1 to 100 ASCII letters, digits, `_` or
    /// `-`. Its `Debug` output does not contain the id.
    CitizenId,
    "citizen id",
    is_citizen_id
);

impl fmt::Debug for CitizenId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("CitizenId(..)")
    }
}

checked_text!(
    /// The version of the program, for example `1.2.3` or the short hash of a
    /// commit
    #[derive(Debug)]
    RuntimeVersion,
    "runtime version",
    is_runtime_version
);

checked_text!(
    /// A short-lived connection token of the app. Its `Debug` output does not
    /// contain the token.
    ConnectionToken,
    "connection token",
    is_connection_token
);

impl fmt::Debug for ConnectionToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ConnectionToken(..)")
    }
}

checked_text!(
    /// The unique key of a feed entry: for `log_entries`, the hash of the
    /// entry (64 hexadecimal digits in lowercase letters). A page cursor has
    /// the same format.
    #[derive(Debug)]
    FeedEntryKey,
    "feed entry key",
    is_feed_entry_key
);

checked_text!(
    /// A time in UTC in the format of `z.iso.datetime()`, for example
    /// `2026-11-23T18:03:33.418Z`
    #[derive(Debug)]
    IsoDateTime,
    "date and time",
    is_iso_date_time
);

/// Like `toISOString()` of JavaScript, for example
/// `2026-11-23T18:03:33.418Z`
pub(crate) fn to_iso_text(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl IsoDateTime {
    /// Like `toISOString()` of JavaScript. None for a year that does not have
    /// 4 digits.
    pub fn from_date_time(time: DateTime<Utc>) -> Option<Self> {
        let text = to_iso_text(time);
        is_iso_date_time(&text).then_some(Self(text))
    }
}
