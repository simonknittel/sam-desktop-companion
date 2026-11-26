//! The selection of the log files for a time window (`selectLogFiles.ts` of
//! SAM)

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{
    DateTime, MappedLocalTime, NaiveDate, NaiveDateTime, Offset, TimeDelta, TimeZone, Utc,
};

use super::iso_date::find_timestamp_at_start;
use super::reader::LogFile;

/// The file system does not tell the exact time span of a session. After a
/// crash, the time of the last change was up to 59 minutes older than the
/// last line in real logs, and a file name holds the local time of the
/// computer. The margin can only select a file too much, and the time of each
/// entry makes the exact cut.
const SELECTION_MARGIN: TimeDelta = TimeDelta::days(1);

/// The game writes a timestamp at the start of the first line
const FIRST_LINE_BYTE_COUNT: u64 = 256;

const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";

const MONTHS: [&[u8; 3]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];

/// The file name gives the year with two digits
const FIRST_YEAR_OF_THE_CENTURY: i32 = 2000;

/// The end of a backup file name, for example `04 Nov 26 (18 48 53).log` in
/// `Game Build(12913470) 04 Nov 26 (18 48 53).log`. A `?` is a digit.
const BACKUP_FILE_NAME_END: &[u8; 24] = b"?? ??? ?? (?? ?? ??).log";

const SECONDS_PER_MINUTE: i64 = 60;
const SECONDS_PER_HOUR: i64 = 60 * SECONDS_PER_MINUTE;
const SECONDS_PER_DAY: i64 = 24 * SECONDS_PER_HOUR;

/// The time span of the entries. `end` is exclusive. A missing bound means no
/// limit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EntryWindow {
    pub start: Option<DateTime<Utc>>,
    pub end: Option<DateTime<Utc>>,
}

fn parse_two_digits(bytes: &[u8]) -> Option<i64> {
    match bytes {
        [tens, ones] if tens.is_ascii_digit() && ones.is_ascii_digit() => {
            Some(i64::from(tens - b'0') * 10 + i64::from(ones - b'0'))
        }
        _ => None,
    }
}

/// The local time of the computer at the start of the session, from the name
/// that the game gives `Game.log` when it moves the file into `logbackups/`.
/// `None` when the name has no such date, for example `Game.log`.
///
/// Like `new Date(year, month, day, hour, minute, second)` of JavaScript, a
/// value outside of its range moves the date (for example the day 00 is the
/// last day of the month before).
pub fn session_start_from_file_name(file_name: &str) -> Option<NaiveDateTime> {
    let name = file_name.as_bytes();
    let end = name.get(name.len().checked_sub(BACKUP_FILE_NAME_END.len())?..)?;
    let is_backup_name = end
        .iter()
        .zip(BACKUP_FILE_NAME_END)
        .all(|(&byte, &expected)| match expected {
            b'?' => byte.is_ascii_alphanumeric(),
            _ => byte == expected,
        });
    if !is_backup_name {
        return None;
    }

    let day = parse_two_digits(&end[0..2])?;
    let month_index = MONTHS.iter().position(|month| month[..] == end[3..6])?;
    let year = parse_two_digits(&end[7..9])?;
    let hour = parse_two_digits(&end[11..13])?;
    let minute = parse_two_digits(&end[14..16])?;
    let second = parse_two_digits(&end[17..19])?;

    let month_start = NaiveDate::from_ymd_opt(
        FIRST_YEAR_OF_THE_CENTURY + i32::try_from(year).ok()?,
        u32::try_from(month_index + 1).ok()?,
        1,
    )?
    .and_hms_opt(0, 0, 0)?;
    month_start.checked_add_signed(TimeDelta::try_seconds(
        (day - 1) * SECONDS_PER_DAY
            + hour * SECONDS_PER_HOUR
            + minute * SECONDS_PER_MINUTE
            + second,
    )?)
}

/// The game gives `Game.log` the start of its session as its name when it
/// moves the file into `logbackups/` at the start of the next session. It
/// never writes a backup again.
pub(crate) fn is_backup(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| session_start_from_file_name(&name.to_string_lossy()).is_some())
}

/// Like `new Date(year, month, …)` of JavaScript: an ambiguous local time
/// (the end of the daylight saving time) is the earlier time. A local time
/// in a gap (the start of the daylight saving time) uses the offset before
/// the gap.
pub fn local_time_to_utc<Zone: TimeZone>(
    local_time: NaiveDateTime,
    time_zone: &Zone,
) -> Option<DateTime<Utc>> {
    match time_zone.from_local_datetime(&local_time) {
        MappedLocalTime::Single(date_time) | MappedLocalTime::Ambiguous(date_time, _) => {
            Some(date_time.with_timezone(&Utc))
        }
        MappedLocalTime::None => {
            let before_gap = local_time.checked_sub_signed(TimeDelta::days(1))?;
            let offset = time_zone
                .offset_from_local_datetime(&before_gap)
                .latest()?
                .fix();
            Some(local_time.checked_sub_offset(offset)?.and_utc())
        }
    }
}

fn session_start_of_file<Zone: TimeZone>(
    file: &impl LogFile,
    time_zone: &Zone,
) -> Option<DateTime<Utc>> {
    let name = file.path().file_name()?.to_string_lossy();
    local_time_to_utc(session_start_from_file_name(&name)?, time_zone)
}

fn system_time_to_utc(time: SystemTime) -> Option<DateTime<Utc>> {
    let duration = time.duration_since(UNIX_EPOCH).ok()?;
    DateTime::from_timestamp(
        i64::try_from(duration.as_secs()).ok()?,
        duration.subsec_nanos(),
    )
}

/// `None` also when the read fails: the game writes to `Game.log` all the
/// time. Without a start, the file stays selected, and the reader handles the
/// same failure for its lines.
fn read_session_start_from_content(file: &impl LogFile) -> Option<DateTime<Utc>> {
    let bytes = file.read_bytes(0..FIRST_LINE_BYTE_COUNT).ok()?;
    let content = String::from_utf8_lossy(bytes.strip_prefix(BYTE_ORDER_MARK).unwrap_or(&bytes));
    let iso_date = find_timestamp_at_start(&content)?;
    DateTime::parse_from_rfc3339(iso_date)
        .ok()
        .map(|date_time| date_time.with_timezone(&Utc))
}

/// The end of the window needs the start of the session: a session that
/// begins before the end of the window can stop after it
fn can_overlap_window<Zone: TimeZone>(
    file: &impl LogFile,
    window: &EntryWindow,
    time_zone: &Zone,
) -> bool {
    let name_start = session_start_of_file(file, time_zone);

    let modified = system_time_to_utc(file.modified()).unwrap_or(DateTime::UNIX_EPOCH);
    let session_end = name_start.unwrap_or(DateTime::UNIX_EPOCH).max(modified);
    if let Some(start) = window.start {
        let earliest_end = start
            .checked_sub_signed(SELECTION_MARGIN)
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        if session_end < earliest_end {
            return false;
        }
    }

    let Some(end) = window.end else {
        return true;
    };

    let latest_start = end
        .checked_add_signed(SELECTION_MARGIN)
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    name_start
        .or_else(|| read_session_start_from_content(file))
        .is_none_or(|session_start| session_start <= latest_start)
}

/// The files that can hold entries of the window. Only a file without a date
/// in its name needs a read, and that read takes only the first line.
pub fn select_log_files<'files, File: LogFile, Zone: TimeZone>(
    files: &'files [File],
    window: &EntryWindow,
    time_zone: &Zone,
) -> Vec<&'files File> {
    files
        .iter()
        .filter(|file| can_overlap_window(*file, window, time_zone))
        .collect()
}

/// The oldest session start in the names of the files. `None` when no file
/// name has a date.
pub fn find_oldest_session_start<File: LogFile, Zone: TimeZone>(
    files: &[File],
    time_zone: &Zone,
) -> Option<DateTime<Utc>> {
    files
        .iter()
        .filter_map(|file| session_start_of_file(file, time_zone))
        .min()
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeDelta, Utc};

    use super::{EntryWindow, select_log_files, session_start_from_file_name};
    use crate::log_file::reader::LogFile;
    use crate::log_file::test_support::MemoryLogFile;

    fn local_time(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(year, month, day)
            .unwrap()
            .and_hms_opt(hour, minute, 0)
            .unwrap()
    }

    fn utc(year: i32, month: u32, day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
        local_time(year, month, day, hour, minute).and_utc()
    }

    fn log_file(path: &str, modified: DateTime<Utc>, content: &str) -> MemoryLogFile {
        let modified_seconds = u64::try_from(modified.timestamp()).unwrap();
        MemoryLogFile::new(path, content, modified_seconds)
    }

    fn backup(name: &str, modified: DateTime<Utc>) -> MemoryLogFile {
        log_file(&format!("LIVE/logbackups/{name}"), modified, "")
    }

    fn select_paths(
        files: &[MemoryLogFile],
        start: DateTime<Utc>,
        end: Option<DateTime<Utc>>,
    ) -> Vec<String> {
        let window = EntryWindow {
            start: Some(start),
            end,
        };
        select_log_files(files, &window, &Utc)
            .into_iter()
            .map(|file| file.path().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn reads_the_session_start_only_from_a_backup_file_name() {
        assert_eq!(
            session_start_from_file_name("Game Build(12913470) 04 Nov 26 (18 48 53).log"),
            Some(local_time(2026, 11, 4, 18, 48) + TimeDelta::seconds(53))
        );
        // Like JavaScript, a day after the end of the month moves the date
        assert_eq!(
            session_start_from_file_name("Game Build(1) 31 Feb 26 (18 00 00).log"),
            Some(local_time(2026, 3, 3, 18, 0))
        );
        for file_name in ["Game.log", "Game Build(1) 04 Mai 26 (18 48 53).log"] {
            assert_eq!(session_start_from_file_name(file_name), None, "{file_name}");
        }
    }

    #[test]
    fn selects_the_files_that_can_overlap_the_window() {
        let older = backup(
            "Game Build(1) 10 Apr 26 (10 00 00).log",
            utc(2026, 4, 10, 12, 0),
        );
        let inside = backup(
            "Game Build(1) 10 May 26 (10 00 00).log",
            utc(2026, 5, 10, 12, 0),
        );
        let newer = backup(
            "Game Build(1) 10 Jun 26 (10 00 00).log",
            utc(2026, 6, 10, 12, 0),
        );
        assert_eq!(
            select_paths(
                &[older, inside],
                utc(2026, 5, 1, 0, 0),
                Some(utc(2026, 5, 31, 23, 59)),
            ),
            ["LIVE/logbackups/Game Build(1) 10 May 26 (10 00 00).log"]
        );
        let newer = [newer];
        assert!(
            select_paths(
                &newer,
                utc(2026, 5, 1, 0, 0),
                Some(utc(2026, 5, 31, 23, 59))
            )
            .is_empty()
        );
        assert_eq!(select_paths(&newer, utc(2026, 5, 1, 0, 0), None).len(), 1);

        // After a crash, the last change is older than the last line
        let crashed = backup(
            "Game Build(1) 16 May 26 (23 30 00).log",
            utc(2026, 5, 16, 23, 40),
        );
        assert_eq!(
            select_paths(
                &[crashed],
                utc(2026, 5, 17, 0, 0),
                Some(utc(2026, 5, 17, 23, 59))
            )
            .len(),
            1
        );

        // Without a date in its name, the first line gives the session start
        let live = [log_file(
            "LIVE/Game.log",
            utc(2026, 11, 4, 21, 28),
            "<2026-11-04T18:03:00.347Z> Log started\r\n",
        )];
        assert!(
            select_paths(
                &live,
                utc(2026, 10, 1, 0, 0),
                Some(utc(2026, 10, 15, 23, 59))
            )
            .is_empty()
        );
        assert_eq!(
            select_paths(
                &live,
                utc(2026, 11, 1, 0, 0),
                Some(utc(2026, 11, 30, 23, 59))
            ),
            ["LIVE/Game.log"]
        );
    }
}
