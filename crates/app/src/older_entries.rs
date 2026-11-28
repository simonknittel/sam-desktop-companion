//! The date range of the upload of older entries, like the date range of
//! the Log Analyzer of SAM (`dateRangePresets.ts`). The presets work on
//! calendar days, because the days around a change of the daylight saving
//! time are 23 and 25 hours long. The days are the days of
//! `ORGANIZATION_TIME_ZONE` of the runtime.

use chrono::{Datelike, Months, NaiveDate};

pub const DATE_FORMAT: &str = "%d.%m.%Y";

pub const DATE_PLACEHOLDER: &str = "TT.MM.JJJJ";

const LAST_DAYS_PRESETS: [u32; 3] = [7, 30, 90];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatePreset {
    pub label: String,
    pub first_day: NaiveDate,
    pub last_day: NaiveDate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DateRangeError {
    /// The owner entered no day: the count would take all entries
    Empty,
    NotValid,
    LastDayBeforeFirstDay,
}

/// A day as `TT.MM.JJJJ`. The day and the month can have one digit.
pub fn parse_day(text: &str) -> Option<NaiveDate> {
    let mut parts = text.trim().split('.');
    let (Some(day), Some(month), Some(year), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    let is_number = |part: &str, lengths: std::ops::RangeInclusive<usize>| {
        lengths.contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    if !is_number(day, 1..=2) || !is_number(month, 1..=2) || !is_number(year, 4..=4) {
        return None;
    }
    NaiveDate::from_ymd_opt(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)
}

pub fn format_day(day: NaiveDate) -> String {
    day.format(DATE_FORMAT).to_string()
}

/// An empty field is no limit, like in the Log Analyzer
pub fn parse_date_range(
    first_day: &str,
    last_day: &str,
) -> Result<(Option<NaiveDate>, Option<NaiveDate>), DateRangeError> {
    let parse_optional = |text: &str| match text.trim() {
        "" => Ok(None),
        text => parse_day(text).map(Some).ok_or(DateRangeError::NotValid),
    };
    let range = (parse_optional(first_day)?, parse_optional(last_day)?);
    match range {
        (None, None) => Err(DateRangeError::Empty),
        (Some(first_day), Some(last_day)) if last_day < first_day => {
            Err(DateRangeError::LastDayBeforeFirstDay)
        }
        range => Ok(range),
    }
}

/// `oldest_log_day` is None when no file name has a date
pub fn date_presets(today: NaiveDate, oldest_log_day: Option<NaiveDate>) -> Vec<DatePreset> {
    let preset = |label: String, first_day: Option<NaiveDate>, last_day: Option<NaiveDate>| {
        Some(DatePreset {
            label,
            first_day: first_day?,
            last_day: last_day?,
        })
    };
    let first_of_month = today.with_day(1);
    let first_of_year = today.with_ordinal(1);

    LAST_DAYS_PRESETS
        .iter()
        .map(|day_count| {
            preset(
                format!("Letzte {day_count} Tage"),
                today.checked_sub_days(chrono::Days::new(u64::from(day_count - 1))),
                Some(today),
            )
        })
        .chain([
            preset("Dieser Monat".to_owned(), first_of_month, Some(today)),
            preset(
                "Letzter Monat".to_owned(),
                first_of_month.and_then(|day| day.checked_sub_months(Months::new(1))),
                first_of_month.and_then(|day| day.pred_opt()),
            ),
            preset("Dieses Jahr".to_owned(), first_of_year, Some(today)),
            preset(
                "Letztes Jahr".to_owned(),
                first_of_year.and_then(|day| day.with_year(day.year() - 1)),
                first_of_year.and_then(|day| day.pred_opt()),
            ),
            oldest_log_day.and_then(|day| preset("Alle Logs".to_owned(), Some(day), Some(today))),
        ])
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn reads_the_german_date_format() {
        assert_eq!(parse_day("05.03.2026"), Some(day(2026, 3, 5)));
        assert_eq!(parse_day(" 5.3.2026 "), Some(day(2026, 3, 5)));
        assert_eq!(parse_day("31.02.2026"), None);
        assert_eq!(parse_day("05.03.26"), None);
        assert_eq!(parse_day("2026-03-05"), None);

        assert_eq!(
            parse_date_range("", "05.03.2026"),
            Ok((None, Some(day(2026, 3, 5))))
        );
        assert_eq!(parse_date_range(" ", ""), Err(DateRangeError::Empty));
        assert_eq!(
            parse_date_range("06.03.2026", "05.03.2026"),
            Err(DateRangeError::LastDayBeforeFirstDay)
        );
    }

    #[test]
    fn the_presets_use_calendar_days() {
        let presets = date_presets(day(2026, 3, 5), Some(day(2025, 11, 2)));
        let ranges: Vec<_> = presets
            .iter()
            .map(|preset| (preset.label.as_str(), preset.first_day, preset.last_day))
            .collect();

        assert_eq!(
            ranges,
            [
                ("Letzte 7 Tage", day(2026, 2, 27), day(2026, 3, 5)),
                ("Letzte 30 Tage", day(2026, 2, 4), day(2026, 3, 5)),
                ("Letzte 90 Tage", day(2025, 12, 6), day(2026, 3, 5)),
                ("Dieser Monat", day(2026, 3, 1), day(2026, 3, 5)),
                ("Letzter Monat", day(2026, 2, 1), day(2026, 2, 28)),
                ("Dieses Jahr", day(2026, 1, 1), day(2026, 3, 5)),
                ("Letztes Jahr", day(2025, 1, 1), day(2025, 12, 31)),
                ("Alle Logs", day(2025, 11, 2), day(2026, 3, 5)),
            ]
        );
    }
}
