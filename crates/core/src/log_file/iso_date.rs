//! The timestamps at the start of the lines (`findPrecedingIsoDate.ts` of SAM)

/// Longer than a timestamp, so that the check reads only the start of a line.
/// JavaScript counts UTF-16 code units, but a timestamp contains only ASCII
/// characters, thus the count of bytes gives the same result.
const TIMESTAMP_PREFIX_LENGTH: usize = 40;

const LINE_FEED: u8 = b'\n';

/// The time of a timestamp at the start of the text, like the expression
/// `^<([\d\-T:.Z]+)>` of JavaScript
pub(crate) fn find_timestamp_at_start(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if bytes.first() != Some(&b'<') {
        return None;
    }
    let time_length = bytes[1..]
        .iter()
        .take_while(|&&byte| byte.is_ascii_digit() || b"-T:.Z".contains(&byte))
        .count();
    if time_length == 0 || bytes.get(1 + time_length) != Some(&b'>') {
        return None;
    }
    text.get(1..1 + time_length)
}

fn find_timestamp_at_line_start(text: &str, line_start: usize) -> Option<&str> {
    let prefix_end = text.len().min(line_start + TIMESTAMP_PREFIX_LENGTH);
    let prefix = text.as_bytes().get(line_start..prefix_end)?;
    // The timestamp is ASCII, thus the prefix with only its ASCII bytes is enough
    let ascii_length = prefix.iter().take_while(|byte| byte.is_ascii()).count();
    find_timestamp_at_start(text.get(line_start..line_start + ascii_length)?)
}

fn find_last_line_feed(text: &str, end: usize) -> Option<usize> {
    text.as_bytes()
        .get(..end)?
        .iter()
        .rposition(|&byte| byte == LINE_FEED)
}

/// The time of the last line with a timestamp before the line that holds
/// `position`. See `takes_time_of_preceding_line` of the patterns.
pub(crate) fn find_preceding_iso_date(text: &str, position: usize) -> Option<&str> {
    let mut line_end = find_last_line_feed(text, position);

    while let Some(end) = line_end {
        let line_start = find_last_line_feed(text, end).map_or(0, |index| index + 1);
        if let Some(iso_date) = find_timestamp_at_line_start(text, line_start) {
            return Some(iso_date);
        }
        line_end = line_start.checked_sub(1);
    }

    None
}

/// Also of a last line without a line end: the game writes the timestamp
/// first, thus the timestamp of a line that the game still writes is
/// complete.
pub(crate) fn find_last_iso_date(text: &str) -> Option<&str> {
    let last_line_start = find_last_line_feed(text, text.len()).map_or(0, |index| index + 1);
    find_timestamp_at_line_start(text, last_line_start)
        .or_else(|| find_preceding_iso_date(text, last_line_start))
}
