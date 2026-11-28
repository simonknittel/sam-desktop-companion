//! The commands of the program to the runtime

use std::path::PathBuf;

use chrono::{NaiveDate, NaiveTime, TimeZone};

use crate::log_file::{EntryWindow, local_time_to_utc};

/// Each request for older entries gets a new id
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OlderEntriesRequestId(pub(crate) u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeCommand {
    /// Reads the log files and connects to SAM. Without an installation
    /// folder, the runtime stays stopped and shows
    /// `RuntimeProblem::NoInstallationFolder`. A start within 30 seconds
    /// after a quit continues the live period of the quit (see
    /// `ReadingEnd::Quit`).
    Start,
    /// Stops the reading, for example at a sign-out (`ReadingEnd::Stop`). The
    /// live period ends without a continuation: the entries of the stopped
    /// time stay on the computer (decision 27).
    Stop,
    /// The installation folder (see `find_installation_folder`), for example
    /// `…\Roberts Space Industries\StarCitizen`. A different folder removes
    /// the live periods and the own entries of the previous folder. A running
    /// runtime starts again with the new folder.
    SelectInstallationFolder(PathBuf),
    /// Turns the types on or off. Each version of a type changes the rule of
    /// all versions. A type that turns on goes up automatically only with the
    /// entries from this time.
    SetLogEntryTypes {
        entry_types: Vec<String>,
        is_on: bool,
    },
    /// Counts the entries of the window that can go up: their types are on,
    /// they did not go up automatically, and SAM does not have them (see
    /// `OlderEntriesState`). See `window_of_local_days` for a date range.
    PrepareOlderEntries(EntryWindow),
    /// Uploads the counted entries whose types are still on. No effect when
    /// the request with the id does not wait for its confirmation.
    ConfirmOlderEntries(OlderEntriesRequestId),
    /// Ends the request for older entries. During the upload, the entries
    /// that did not go to the channel yet stay on the computer.
    CancelOlderEntries,
    /// See `RuntimeHandle::quit`
    Quit,
}

/// The window of a range of days in a time zone (usually `chrono::Local`),
/// like the date range of the Log Analyzer: from the start of the first day to
/// the end of the last day. A missing day is no limit. None when a day has no
/// start in the time zone.
pub fn window_of_local_days<Zone: TimeZone>(
    first_day: Option<NaiveDate>,
    last_day: Option<NaiveDate>,
    time_zone: &Zone,
) -> Option<EntryWindow> {
    let start_of_day = |day: NaiveDate| local_time_to_utc(day.and_time(NaiveTime::MIN), time_zone);

    let start = match first_day {
        Some(day) => Some(start_of_day(day)?),
        None => None,
    };
    let end = match last_day {
        Some(day) => Some(start_of_day(day.succ_opt()?)?),
        None => None,
    };
    Some(EntryWindow { start, end })
}
