//! The commands of the program to the runtime

use std::path::PathBuf;

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use chrono_tz::Tz;

use crate::log_file::{EntryWindow, local_time_to_utc};
use crate::protocol::StateCapabilityId;

/// The zone of the days of the date range of older entries, of "today" and of
/// the oldest day of the log files. SAM shows its dates in this zone
/// (`ORGANIZATION_TIMEZONE` of `timeZone.ts` in the domain package), thus a
/// day is the same day as in the Log Analyzer.
pub const ORGANIZATION_TIME_ZONE: Tz = chrono_tz::Europe::Berlin;

/// Each request for older entries gets a new id
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OlderEntriesRequestId(pub(crate) u64);

/// The program gives each `RuntimeCommand::SetGrpcServer` a new id, and
/// finds its result with it
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UserConfigurationRequestId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeCommand {
    /// The installation folder (see `find_installation_folder`), for example
    /// `…\Roberts Space Industries\StarCitizen`. A different folder removes
    /// the own entries of the previous folder, and the entries that wait for
    /// the connection. The runtime then reads the new folder live from that
    /// time.
    SelectInstallationFolder(PathBuf),
    /// Turns the types on or off. Each version of a type changes the rule of
    /// all versions. A type that turns on goes up automatically only with the
    /// entries from this time.
    SetLogEntryTypes {
        entry_types: Vec<String>,
        is_on: bool,
    },
    /// Turns a capability of the gRPC connector on or off. The values of a
    /// capability that is off never leave the computer.
    SetStateCapability {
        capability_id: StateCapabilityId,
        is_on: bool,
    },
    /// Checks `USER.cfg` of each environment folder again, for example when
    /// the owner opens the part of the gRPC connector
    CheckUserConfigurations,
    /// Turns the gRPC server and the telemetry on or off in `USER.cfg` of
    /// the environment folder (`GrpcEnvironment::folder`, see
    /// `set_grpc_server` of the module `grpc`), and checks the files again.
    /// `GrpcConnectorSnapshot::user_configuration_write` then has the result
    /// with the id. A folder that is not in the last check gives
    /// `UserConfigurationWrite::Failed`.
    SetGrpcServer {
        request_id: UserConfigurationRequestId,
        environment_folder: PathBuf,
        is_on: bool,
    },
    /// Counts the entries of the window that can go up: their types are on,
    /// they did not go up automatically, and SAM does not have them (see
    /// `OlderEntriesState`). See `window_of_days` for a date range.
    PrepareOlderEntries(EntryWindow),
    /// Uploads the counted entries whose types are still on. No effect when
    /// the request with the id does not wait for its confirmation.
    ConfirmOlderEntries(OlderEntriesRequestId),
    /// Ends the request for older entries. During the upload, the entries
    /// that did not go to the channel yet stay on the computer.
    CancelOlderEntries,
    /// Stops the reading (see `RuntimeHandle::quit`). The entries that wait
    /// for the connection are lost.
    Quit,
}

/// The day of the time in [`ORGANIZATION_TIME_ZONE`]
pub fn organization_day(time: DateTime<Utc>) -> NaiveDate {
    time.with_timezone(&ORGANIZATION_TIME_ZONE).date_naive()
}

/// The window of a range of days in [`ORGANIZATION_TIME_ZONE`], like the date
/// range of the Log Analyzer (`getDateRangeFilter.ts` of SAM): from the start
/// of the first day to the end of the last day. A missing day is no limit.
/// None for a day at the limit of the dates of chrono.
pub fn window_of_days(
    first_day: Option<NaiveDate>,
    last_day: Option<NaiveDate>,
) -> Option<EntryWindow> {
    let start_of_day =
        |day: NaiveDate| local_time_to_utc(day.and_time(NaiveTime::MIN), &ORGANIZATION_TIME_ZONE);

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

#[cfg(test)]
mod tests {
    use chrono::{DateTime, NaiveDate, Utc};

    use super::{organization_day, window_of_days};

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn time(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    /// The cases of `getDateRangeFilter.test.ts` of SAM
    #[test]
    fn the_days_are_the_days_of_berlin() {
        let window = |first_day: Option<&str>, last_day: Option<&str>| {
            window_of_days(first_day.map(day), last_day.map(day)).unwrap()
        };

        // Summer time and winter time
        assert_eq!(
            window(Some("2026-08-09"), None).start,
            Some(time("2026-08-08T22:00:00Z"))
        );
        assert_eq!(
            window(Some("2026-01-15"), None).start,
            Some(time("2026-01-14T23:00:00Z"))
        );
        // The end of the last day, also at the end of the year and on the
        // short day of the change to the summer time
        assert_eq!(
            window(None, Some("2026-12-31")).end,
            Some(time("2026-12-31T23:00:00Z"))
        );
        assert_eq!(
            window(None, Some("2026-03-29")).end,
            Some(time("2026-03-29T22:00:00Z"))
        );

        assert_eq!(
            organization_day(time("2026-08-08T22:30:00Z")),
            day("2026-08-09")
        );
    }
}
