//! The reader of the log files (`logFileReader.ts` of SAM)

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use super::definitions::LogFileRules;
use super::header::LogFileHeader;
use super::iso_date::{find_last_iso_date, find_preceding_iso_date};
use super::log_entry_hash::create_log_entry_hash;
use super::patterns::LogEntryPattern;
use super::selection::is_backup;

const LINE_FEED: u8 = b'\n';
const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";
/// The group of the patterns with the time of the entry
const ISO_DATE_GROUP: &str = "isoDate";

/// A log file of the game. Like a `File` of the browser, the size and the
/// time of the last change are the values at the time of the listing.
pub trait LogFile {
    /// Identifies the file. Two folders can hold files with the same name.
    fn path(&self) -> &Path;
    /// The environment folder of the file, for example `StarCitizen\LIVE`
    fn environment_folder(&self) -> &Path;
    fn size(&self) -> u64;
    fn modified(&self) -> SystemTime;
    /// The bytes in the range, or fewer bytes at the end of the file
    fn read_bytes(&self, range: Range<u64>) -> io::Result<Vec<u8>>;
}

impl<File: LogFile + ?Sized> LogFile for &File {
    fn path(&self) -> &Path {
        (**self).path()
    }

    fn environment_folder(&self) -> &Path {
        (**self).environment_folder()
    }

    fn size(&self) -> u64 {
        (**self).size()
    }

    fn modified(&self) -> SystemTime {
        (**self).modified()
    }

    fn read_bytes(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        (**self).read_bytes(range)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawMatch {
    /// The newest version of the pattern that matches the line
    pub entry_type: String,
    pub iso_date: String,
    /// The text of the match with the IP marker. No IP address leaves the
    /// connector, also not to the local view. A match of two lines contains
    /// the line end of the file between the lines.
    pub raw_line: String,
    /// The key of the entry (see `create_log_entry_hash`)
    pub hash: String,
    /// The number of the first line of the match in its file. The first line
    /// has the number 1.
    pub line_number: u64,
    /// The values of the header of the file of the match
    pub game_environment: Option<String>,
    pub game_build: Option<String>,
}

#[derive(Debug)]
pub struct FailedFile {
    /// Do not write the path into a log: it contains the name of the user
    pub path: PathBuf,
    pub error: io::Error,
}

#[derive(Debug, Default)]
pub struct ReadResult {
    pub matches: Vec<RawMatch>,
    /// The time of the newest line with a timestamp of all files that the
    /// reader read so far
    pub newest_iso_date: Option<String>,
    /// A stop ended the read before its last file. The next read continues
    /// it.
    pub is_stopped: bool,
    /// The relay refuses a whole upload request when one raw line with the
    /// IP marker is longer than the limit of the catalog. Thus such a line
    /// gives no entry.
    pub skipped_overlong_line_count: usize,
    /// The tries of an expression that the engine stopped, for example at its
    /// backtrack limit. JavaScript has no such limit. A stopped try gives no
    /// match.
    pub stopped_match_count: usize,
    /// The state of these files stays, thus the next read tries the same
    /// lines again
    pub failed_files: Vec<FailedFile>,
}

#[derive(Clone, Debug)]
struct ReadPosition {
    /// Always the start of a line
    offset: u64,
    /// The bytes at `offset` at the last read. Other bytes at this position
    /// show that the file was replaced.
    anchor: Vec<u8>,
    iso_date_before_offset: Option<String>,
    /// The first line has the number 1
    line_number_at_offset: u64,
    /// The values of the header lines that the reader read. A replaced
    /// file, for example `Game.log` of a new session, starts without them.
    header: LogFileHeader,
}

const FILE_START: ReadPosition = ReadPosition {
    offset: 0,
    anchor: Vec::new(),
    iso_date_before_offset: None,
    line_number_at_offset: 1,
    header: LogFileHeader::EMPTY,
};

#[derive(Debug)]
struct FileState {
    position: ReadPosition,
    size: u64,
    modified: SystemTime,
    newest_iso_date: Option<String>,
}

#[derive(Default)]
struct CollectedMatches {
    matches: Vec<RawMatch>,
    skipped_overlong_line_count: usize,
    stopped_match_count: usize,
}

struct FileRead {
    state: FileState,
    collected: CollectedMatches,
}

/// The scan finds the matches marker by marker and not line by line, thus a
/// binary search gives the numbers
struct LineNumbering {
    line_feed_indexes: Vec<usize>,
    first_line_number: u64,
}

impl LineNumbering {
    fn new(text: &str, first_line_number: u64) -> Self {
        Self {
            line_feed_indexes: text
                .bytes()
                .enumerate()
                .filter_map(|(index, byte)| (byte == LINE_FEED).then_some(index))
                .collect(),
            first_line_number,
        }
    }

    fn line_number(&self, text_index: usize) -> u64 {
        let preceding_line_feeds = self
            .line_feed_indexes
            .partition_point(|&line_feed_index| line_feed_index < text_index);
        self.first_line_number + preceding_line_feeds as u64
    }
}

/// The last line feed before `end`
fn find_last_line_feed(bytes: &[u8], end: usize) -> Option<usize> {
    bytes
        .get(..end)?
        .iter()
        .rposition(|&byte| byte == LINE_FEED)
}

/// The start and the end (after the line feed) of the last line with a line
/// end. Both are 0 when no line ends yet.
fn find_last_complete_line(bytes: &[u8]) -> Range<usize> {
    let end = find_last_line_feed(bytes, bytes.len()).map_or(0, |index| index + 1);
    let start = match end {
        0 | 1 => 0,
        _ => find_last_line_feed(bytes, end - 1).map_or(0, |index| index + 1),
    };
    start..end
}

/// A file that shrank, or that holds other bytes at the position, was
/// replaced, for example by the log of a new session
fn read_new_bytes(
    file: &impl LogFile,
    state: Option<&FileState>,
) -> io::Result<(ReadPosition, Vec<u8>)> {
    if let Some(state) = state
        && file.size() >= state.size
    {
        let bytes = file.read_bytes(state.position.offset..file.size())?;
        if bytes.starts_with(&state.position.anchor) {
            return Ok((state.position.clone(), bytes));
        }
    }

    Ok((FILE_START, file.read_bytes(0..file.size())?))
}

/// The UTF-16 code units, like `length` of a string in JavaScript
fn count_utf16_code_units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Only the newest version gives an entry for a line (see `supersedes` of
/// the patterns)
fn has_newer_version_match(
    rules: &LogFileRules,
    pattern: &LogEntryPattern,
    text: &str,
    line_start: usize,
    collected: &mut CollectedMatches,
) -> bool {
    pattern.newer_versions.iter().any(|&index| {
        let Some(newer_version) = rules.patterns.get(index) else {
            return false;
        };
        match newer_version.match_at(text, line_start) {
            Ok(captures) => captures.is_some(),
            Err(_) => {
                collected.stopped_match_count += 1;
                false
            }
        }
    })
}

fn collect_match(
    rules: &LogFileRules,
    pattern: &LogEntryPattern,
    text: &str,
    line_start: usize,
    iso_date_before_text: Option<&str>,
    line_numbering: &LineNumbering,
    collected: &mut CollectedMatches,
) {
    let captures = match pattern.match_at(text, line_start) {
        Ok(Some(captures)) => captures,
        Ok(None) => return,
        Err(_) => {
            collected.stopped_match_count += 1;
            return;
        }
    };
    let Some(matched_text) = captures.get(0).map(|found| found.as_str()) else {
        return;
    };
    if has_newer_version_match(rules, pattern, text, line_start, collected) {
        return;
    }

    let iso_date = if pattern.takes_time_of_preceding_line {
        find_preceding_iso_date(text, line_start).or(iso_date_before_text)
    } else {
        captures.name(ISO_DATE_GROUP).map(|group| group.as_str())
    };
    let Some(iso_date) = iso_date.filter(|iso_date| !iso_date.is_empty()) else {
        return;
    };

    // The marker can make a line longer, thus the limit applies to the line
    // with the marker. The relay checks this line.
    let raw_line = rules.ip_address_rule.replace_ip_addresses(matched_text);
    if count_utf16_code_units(&raw_line) > rules.maximum_raw_line_length {
        collected.skipped_overlong_line_count += 1;
        return;
    }

    // No pattern captures an IP address, thus the line with the marker still
    // matches its pattern (decision 22 of the concept). The relay checks it.
    if raw_line != matched_text {
        match pattern.match_raw_line(&raw_line) {
            Ok(Some(_)) => {}
            Ok(None) => return,
            Err(_) => {
                collected.stopped_match_count += 1;
                return;
            }
        }
    }

    collected.matches.push(RawMatch {
        entry_type: pattern.entry_type.clone(),
        iso_date: iso_date.to_owned(),
        hash: create_log_entry_hash(&pattern.oldest_type, &raw_line),
        raw_line,
        line_number: line_numbering.line_number(line_start),
        // `read_file` sets the values of the header
        game_environment: None,
        game_build: None,
    });
}

/// The scan looks for the markers and runs the expressions only on the lines
/// that hold one
fn collect_matches(
    rules: &LogFileRules,
    text: &str,
    iso_date_before_text: Option<&str>,
    line_numbering: &LineNumbering,
) -> CollectedMatches {
    let mut collected = CollectedMatches::default();

    for (marker, pattern_indexes) in rules.patterns.markers() {
        for (marker_index, _) in text.match_indices(marker.as_str()) {
            let line_start =
                find_last_line_feed(text.as_bytes(), marker_index + 1).map_or(0, |index| index + 1);

            for pattern in pattern_indexes
                .iter()
                .filter_map(|&index| rules.patterns.get(index))
            {
                collect_match(
                    rules,
                    pattern,
                    text,
                    line_start,
                    iso_date_before_text,
                    line_numbering,
                    &mut collected,
                );
            }
        }
    }

    collected
}

fn read_file(
    rules: &LogFileRules,
    file: &impl LogFile,
    state: Option<&FileState>,
) -> io::Result<FileRead> {
    let (position, bytes) = read_new_bytes(file, state)?;
    // Like `File.text()` of the browser: it removes a byte order mark only at
    // the start of a file
    let decoded_bytes = match position.offset {
        0 => bytes.strip_prefix(BYTE_ORDER_MARK).unwrap_or(&bytes),
        _ => &bytes,
    };
    // Like `TextDecoder` of the browser, each invalid byte sequence becomes
    // one replacement character
    let text = String::from_utf8_lossy(decoded_bytes);
    let line_numbering = LineNumbering::new(&text, position.line_number_at_offset);

    // The next read starts at the last complete line again. A match spans two
    // lines at most, thus this line can start a match whose second line is not
    // written yet. The incomplete line after it is read again for the same
    // reason.
    let last_line_in_bytes = find_last_complete_line(&bytes);
    let last_line_in_text = find_last_complete_line(text.as_bytes());

    // The game can still write a line of a live file that has no line end. A
    // match of the part of the line has a different line and hash than the
    // match of the full line, thus the scan of a live file stops at the last
    // line end. A backup is finished, thus its last line gives a match also
    // without a line end.
    let scanned_text = if is_backup(file.path()) {
        &text[..]
    } else {
        &text[..last_line_in_text.end]
    };
    let mut header = position.header.clone();
    rules
        .header_rule
        .read_lines(scanned_text, position.line_number_at_offset, &mut header);
    let mut collected = collect_matches(
        rules,
        scanned_text,
        position.iso_date_before_offset.as_deref(),
        &line_numbering,
    );
    // Each entry gets the values of the header of its file
    for found in &mut collected.matches {
        found.game_environment.clone_from(&header.game_environment);
        found.game_build.clone_from(&header.game_build);
    }

    let iso_date_before_last_line = find_preceding_iso_date(&text, last_line_in_text.start);
    let newest_iso_date = find_last_iso_date(&text);

    let state = FileState {
        size: file.size(),
        modified: file.modified(),
        newest_iso_date: newest_iso_date
            .map(str::to_owned)
            .or_else(|| position.iso_date_before_offset.clone()),
        position: ReadPosition {
            offset: position.offset + last_line_in_bytes.start as u64,
            anchor: bytes[last_line_in_bytes].to_vec(),
            iso_date_before_offset: iso_date_before_last_line
                .map(str::to_owned)
                .or(position.iso_date_before_offset),
            line_number_at_offset: line_numbering.line_number(last_line_in_text.start),
            header,
        },
    };

    Ok(FileRead { state, collected })
}

/// Finds the matches of all patterns in the log files, and the time of the
/// newest line of the files that it read so far. After the first read, a
/// read gives only the matches of the lines that were added since the read
/// before it. It can give a match a second time. A file that leaves the
/// selection keeps its position, thus a wider window reads only what is new.
///
/// The last line of a live file without a line end gives no match until the
/// game writes its line end.
#[derive(Debug)]
pub struct LogFileReader {
    rules: Arc<LogFileRules>,
    states: HashMap<PathBuf, FileState>,
}

impl LogFileReader {
    pub fn new(rules: Arc<LogFileRules>) -> Self {
        Self {
            rules,
            states: HashMap::new(),
        }
    }

    /// Reads the files that changed since the last read. `should_stop` can
    /// stop the read between two files.
    pub fn read<File: LogFile>(
        &mut self,
        files: &[File],
        mut should_stop: impl FnMut() -> bool,
    ) -> ReadResult {
        let mut result = ReadResult::default();

        for file in files {
            let state = self.states.get(file.path());
            if state
                .is_some_and(|state| state.size == file.size() && state.modified == file.modified())
            {
                continue;
            }

            if should_stop() {
                result.is_stopped = true;
                break;
            }

            match read_file(&self.rules, file, state) {
                Ok(FileRead { state, collected }) => {
                    result.matches.extend(collected.matches);
                    result.skipped_overlong_line_count += collected.skipped_overlong_line_count;
                    result.stopped_match_count += collected.stopped_match_count;
                    self.states.insert(file.path().to_path_buf(), state);
                }
                Err(error) => result.failed_files.push(FailedFile {
                    path: file.path().to_path_buf(),
                    error,
                }),
            }
        }

        // The game writes all timestamps in one format, thus the newest
        // timestamp is the largest text
        result.newest_iso_date = self
            .states
            .values()
            .filter_map(|state| state.newest_iso_date.as_ref())
            .max()
            .cloned();

        result
    }
}
