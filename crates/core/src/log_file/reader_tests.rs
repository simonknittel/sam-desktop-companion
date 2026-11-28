//! The tests of the incremental read, like `logFileReader.test.ts` of SAM

use std::collections::BTreeSet;

use super::reader::{LogFileReader, RawMatch};
use super::test_support::{MemoryLogFile, read_log_fixture, rules};

const CRASHED_SESSION: &str = "LIVE/logbackups/Game Build(10498765) 21 Nov 26 (17 58 43).log";
const ENDED_SESSION: &str = "LIVE/logbackups/Game Build(10512345) 22 Nov 26 (20 14 05).log";
const ENCODING_SESSION: &str = "LIVE/logbackups/Game Build(10523456) 23 Nov 26 (19 02 11).log";
const LIVE_SESSION: &str = "LIVE/Game.log";

const JOIN_PU_LINE: &str = "<2026-11-23T17:32:05.001Z> [Notice] <Join PU> address[192.0.2.44] port[64336] shard[pub_euw1b_10512345_100] locationId[-281470681677823] [Team_GameServices][GIM][Matchmaking]";

type MatchKey = (String, String, u64, String);

fn to_match_keys(matches: &[RawMatch]) -> BTreeSet<MatchKey> {
    matches
        .iter()
        .map(|found| {
            (
                found.entry_type.clone(),
                found.iso_date.clone(),
                found.line_number,
                found.raw_line.clone(),
            )
        })
        .collect()
}

/// The matches of a first read of the whole content as `Game.log`
fn read_once(content: &[u8]) -> BTreeSet<MatchKey> {
    to_match_keys(
        &LogFileReader::new(rules())
            .read(&[MemoryLogFile::live(content, 1)], || false)
            .matches,
    )
}

fn raw_lines(matches: &[RawMatch]) -> Vec<&str> {
    matches
        .iter()
        .map(|found| found.raw_line.as_str())
        .collect()
}

/// The marker replaces the address of `JOIN_PU_LINE`
fn with_marker(line: &str) -> String {
    rules().ip_address_rule.replace_ip_addresses(line)
}

#[test]
fn finds_the_matches_of_a_whole_read_while_the_file_grows() {
    // CRLF line ends with a crash report, then LF line ends with bytes that
    // are not valid UTF-8
    let content = [
        read_log_fixture(CRASHED_SESSION),
        read_log_fixture(ENCODING_SESSION),
    ]
    .concat();
    let mut reader = LogFileReader::new(rules());
    let mut found_keys = BTreeSet::new();
    let mut expected_keys = BTreeSet::new();

    // Each byte, thus also in a line end and in a character
    for size in 1..=content.len() {
        let part = &content[..size];
        let result = reader.read(&[MemoryLogFile::live(part, size as u64)], || false);
        found_keys.extend(to_match_keys(&result.matches));

        // The expected matches change only with a new line end
        if part.last() == Some(&b'\n') {
            expected_keys.extend(read_once(part));
        }

        assert_eq!(found_keys, expected_keys, "after {size} bytes");
    }

    assert!(expected_keys.len() >= 30);
}

#[test]
fn reads_only_the_lines_that_were_added_since_the_last_read() {
    // The next read starts at the last complete line again. This line has no
    // match, thus the next read gives only the new line.
    let content = String::from_utf8(read_log_fixture(CRASHED_SESSION)).unwrap();
    let line_count = content.lines().count() as u64;
    let mut reader = LogFileReader::new(rules());

    reader.read(&[MemoryLogFile::live(content.as_str(), 1)], || false);
    let repeated = reader.read(&[MemoryLogFile::live(content.as_str(), 1)], || false);
    assert!(repeated.matches.is_empty());

    let new_line = JOIN_PU_LINE.replace("2026-11-23", "2026-11-24");
    let grown = MemoryLogFile::live(format!("{content}{new_line}\r\n"), 2);
    let result = reader.read(&[grown], || false);

    assert_eq!(raw_lines(&result.matches), [with_marker(&new_line)]);
    assert_eq!(result.matches[0].line_number, line_count + 1);
}

#[test]
fn gives_the_time_of_the_newest_line_also_after_a_crash_report() {
    let content = read_log_fixture(CRASHED_SESSION);
    let mut reader = LogFileReader::new(rules());

    // The crash report at the end of the content has no timestamps
    let result = reader.read(&[MemoryLogFile::live(content.as_slice(), 1)], || false);
    assert_eq!(
        result.newest_iso_date.as_deref(),
        Some("2026-11-21T17:23:03.811Z")
    );

    // The game can still write the end of the last line
    let grown_content = [
        content.as_slice(),
        b"<2026-11-24T08:00:00.000Z> [Notice] A line without a match",
    ]
    .concat();
    for _ in 0..2 {
        let result = reader.read(&[MemoryLogFile::live(grown_content.as_slice(), 2)], || {
            false
        });
        assert_eq!(
            result.newest_iso_date.as_deref(),
            Some("2026-11-24T08:00:00.000Z")
        );
    }
}

#[test]
fn reads_a_file_in_full_again_when_it_was_replaced() {
    let mut reader = LogFileReader::new(rules());
    reader.read(
        &[MemoryLogFile::live(read_log_fixture(ENCODING_SESSION), 1)],
        || false,
    );

    // Longer than the first file, thus only its other bytes tell it apart
    let longer_content = read_log_fixture(ENDED_SESSION);
    let longer = reader.read(&[MemoryLogFile::live(longer_content.as_slice(), 2)], || {
        false
    });
    assert_eq!(to_match_keys(&longer.matches), read_once(&longer_content));

    // A new `Game.log` after a start of the game
    let shorter_content = read_log_fixture(LIVE_SESSION);
    let shorter = reader.read(
        &[MemoryLogFile::live(shorter_content.as_slice(), 3)],
        || false,
    );
    assert!(!shorter.matches.is_empty());
    assert_eq!(to_match_keys(&shorter.matches), read_once(&shorter_content));
}

#[test]
fn gives_a_last_line_without_a_line_end_only_for_a_backup() {
    let first_line = "<2026-11-23T17:30:00.000Z> Log started";
    // The pattern of the type accepts this part of the line
    let part_of_line = &JOIN_PU_LINE[..JOIN_PU_LINE.find("locationId").unwrap()];

    let mut live_reader = LogFileReader::new(rules());
    let mut live_matches = Vec::new();
    for (content, modified) in [
        (format!("{first_line}\r\n{part_of_line}"), 1),
        (format!("{first_line}\r\n{JOIN_PU_LINE}"), 2),
        (format!("{first_line}\r\n{JOIN_PU_LINE}\r\n"), 3),
    ] {
        live_matches.extend(
            live_reader
                .read(&[MemoryLogFile::live(content, modified)], || false)
                .matches,
        );
    }
    assert_eq!(raw_lines(&live_matches), [with_marker(JOIN_PU_LINE)]);

    let backup = MemoryLogFile::new(
        "LIVE/logbackups/Game Build(10523456) 23 Nov 26 (17 30 00).log",
        format!("{first_line}\r\n{part_of_line}"),
        1,
    );
    let backup_matches = LogFileReader::new(rules())
        .read(&[backup], || false)
        .matches;
    assert_eq!(raw_lines(&backup_matches), [with_marker(part_of_line)]);
}

/// Pads the line to a length of the line with the marker in UTF-16 code
/// units, like `length` in JavaScript
fn pad_line_with_marker(line: &str, padding: char, length: usize) -> String {
    let marker_line_length = with_marker(line).encode_utf16().count();
    let missing_length = length - marker_line_length;
    let padding_count = missing_length / padding.len_utf16();
    let filler_count = missing_length - padding_count * padding.len_utf16();
    let mut padded = line.to_owned();
    padded.extend(std::iter::repeat_n(padding, padding_count));
    padded.extend(std::iter::repeat_n('x', filler_count));
    padded
}

#[test]
fn skips_a_line_with_the_marker_above_the_length_limit_of_the_relay() {
    let limit = rules().maximum_raw_line_length;
    // The marker is longer than this address
    let short_address_line = JOIN_PU_LINE.replace("192.0.2.44", "1.2.3.4");
    // Two UTF-16 code units for each character, thus fewer characters than
    // code units
    let line_above_limit = pad_line_with_marker(&short_address_line, '\u{1F680}', limit + 1);
    // Two bytes for each character, thus more bytes than code units
    let line_at_limit = pad_line_with_marker(
        &short_address_line.replace("2026-11-23", "2026-11-24"),
        '\u{FC}',
        limit,
    );

    let result = LogFileReader::new(rules()).read(
        &[MemoryLogFile::live(
            format!("{line_above_limit}\n{line_at_limit}\n"),
            1,
        )],
        || false,
    );

    assert_eq!(raw_lines(&result.matches), [with_marker(&line_at_limit)]);
    assert_eq!(result.skipped_overlong_line_count, 1);
}

#[test]
fn keeps_the_header_for_the_later_reads_and_forgets_it_for_a_replaced_file() {
    // A byte order mark, and a line of the environment that the game still
    // writes
    const HEADER: &str = "\u{feff}<2026-11-25T19:42:06.738Z> BackupNameAttachment=\" Build(13220821) 25 Nov 26 (20 41 58)\"  -- used by backup system\r\n<2026-11-25T19:42:06.738Z> Executable: C:\\Program Files\\Roberts Space Industries\\StarCitizen\\LIVE\\Bin64\\StarCitizen.exe";
    let header_values =
        |found: &RawMatch| (found.game_environment.clone(), found.game_build.clone());
    let live_values = (Some("LIVE".to_owned()), Some("13220821".to_owned()));
    let mut reader = LogFileReader::new(rules());
    reader.read(&[MemoryLogFile::live(HEADER, 1)], || false);

    let content = format!("{HEADER}\r\n{JOIN_PU_LINE}\r\n");
    let result = reader.read(&[MemoryLogFile::live(content.as_str(), 2)], || false);
    assert_eq!(result.matches.len(), 1);
    assert_eq!(header_values(&result.matches[0]), live_values);

    // A later read gives the values of the header lines of the earlier reads
    let new_line = JOIN_PU_LINE.replace("2026-11-23", "2026-11-24");
    let grown = format!("{content}{new_line}\r\n");
    let result = reader.read(&[MemoryLogFile::live(grown.as_str(), 3)], || false);
    assert!(raw_lines(&result.matches).contains(&with_marker(&new_line).as_str()));
    for found in &result.matches {
        assert_eq!(header_values(found), live_values);
    }

    // The next session of the game replaces `Game.log` with a header
    // without these lines
    let replaced = format!("<2026-11-26T10:00:00.000Z> Log started\r\n{new_line}\r\n");
    let result = reader.read(&[MemoryLogFile::live(replaced.as_str(), 4)], || false);
    assert_eq!(result.matches.len(), 1);
    assert_eq!(header_values(&result.matches[0]), (None, None));
}
