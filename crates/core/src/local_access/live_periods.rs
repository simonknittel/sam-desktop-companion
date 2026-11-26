//! The live periods of the rule for the upload (decision 27 of the concept,
//! `livePeriods.ts` of SAM): the times in which the running program read the
//! log live and no switch was active. A log entry goes up automatically only
//! when its time is in a live period and its type was on at that time. A
//! switch that turned off the capability removes all periods.
//!
//! The times are milliseconds since the epoch, like in the TypeScript runtime.
//! The values are the values of `livePeriods.ts`. The reasons are there.

use std::time::Duration;

/// The running program calls `heartbeat()` in this interval. A heartbeat
/// moves the end of the open period to the current time. After a crash, the
/// period ends at the last heartbeat.
pub const LIVE_PERIOD_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// A start of the program continues the last period when the previous run
/// ended it at a quit or at a crash (its last heartbeat), not more than this
/// time before. It is `TAB_CHANGE_GAP_MILLISECONDS` of the browser runtime:
/// a restart of the program is the change of the active tab of the desktop
/// companion. 3 heartbeat intervals.
pub(crate) const RESTART_GAP_MILLISECONDS: i64 = 30_000;

/// The running program extends its own period when its previous heartbeat is
/// not older than this time. A longer gap shows that the program did not run,
/// for example because the computer slept, and a new period starts.
pub(crate) const OWN_HEARTBEAT_GAP_MILLISECONDS: i64 = 180_000;

/// The program keeps a period for this time after its end, for the entries
/// that it read live but did not upload
pub(crate) const LIVE_PERIOD_RETENTION_MILLISECONDS: i64 = 7 * 24 * 60 * 60 * 1_000;

/// Above the limit, the oldest periods go
pub(crate) const MAXIMUM_LIVE_PERIODS: usize = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LivePeriod {
    pub started_at: i64,
    /// The end of the reading, the switch, or the last heartbeat of an open
    /// period
    pub ended_at: i64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LivePeriods {
    /// Ordered by time, without an overlap
    pub periods: Vec<LivePeriod>,
    /// The program read live until the end of the last period, and no stop
    /// ended it: the period is open, or the program quit or crashed. A next
    /// start can continue the period (see `RESTART_GAP_MILLISECONDS`).
    pub can_continue_last_period: bool,
}

impl LivePeriods {
    fn with_last_period(&self, last_period: LivePeriod, can_continue_last_period: bool) -> Self {
        let mut periods = self.periods.clone();
        periods.pop();
        periods.push(last_period);
        Self {
            periods,
            can_continue_last_period,
        }
    }
}

/// Moves the end of the last period to `now` when the gap since its end is
/// not more than the limit. Else starts a new period at `now`.
pub(crate) fn continue_or_start_period(
    live_periods: &LivePeriods,
    now: i64,
    gap_limit_milliseconds: i64,
) -> LivePeriods {
    if let Some(last_period) = live_periods.periods.last()
        && live_periods.can_continue_last_period
        && now - last_period.ended_at <= gap_limit_milliseconds
    {
        return live_periods.with_last_period(
            LivePeriod {
                started_at: last_period.started_at,
                ended_at: last_period.ended_at.max(now),
            },
            true,
        );
    }

    let mut periods = live_periods.periods.clone();
    periods.push(LivePeriod {
        started_at: now,
        ended_at: now,
    });
    LivePeriods {
        periods,
        can_continue_last_period: true,
    }
}

/// Ends the last period at `end_at`. A later end than the stored end needs a
/// gap that is not more than the limit, because the program must have read
/// until then. An earlier end cuts the period.
pub(crate) fn end_last_period(
    live_periods: &LivePeriods,
    end_at: i64,
    gap_limit_milliseconds: i64,
    can_continue_last_period: bool,
) -> LivePeriods {
    let Some(last_period) = live_periods.periods.last() else {
        return LivePeriods::default();
    };

    let ended_at = if end_at < last_period.ended_at {
        last_period.started_at.max(end_at)
    } else if end_at - last_period.ended_at <= gap_limit_milliseconds {
        end_at
    } else {
        last_period.ended_at
    };

    live_periods.with_last_period(
        LivePeriod {
            started_at: last_period.started_at,
            ended_at,
        },
        can_continue_last_period,
    )
}

/// Removes the periods that ended before the retention time, merges the
/// periods that overlap or touch, and keeps only the newest
/// `MAXIMUM_LIVE_PERIODS` periods
pub(crate) fn prune_live_periods(live_periods: &LivePeriods, now: i64) -> LivePeriods {
    let mut kept_periods: Vec<LivePeriod> = live_periods
        .periods
        .iter()
        .filter(|period| {
            period.ended_at >= period.started_at
                && period.ended_at >= now - LIVE_PERIOD_RETENTION_MILLISECONDS
        })
        .copied()
        .collect();
    kept_periods.sort_by_key(|period| period.started_at);

    let mut merged_periods: Vec<LivePeriod> = Vec::with_capacity(kept_periods.len());
    for period in kept_periods {
        match merged_periods.last_mut() {
            Some(previous_period) if period.started_at <= previous_period.ended_at => {
                previous_period.ended_at = previous_period.ended_at.max(period.ended_at);
            }
            _ => merged_periods.push(period),
        }
    }

    let excess_count = merged_periods.len().saturating_sub(MAXIMUM_LIVE_PERIODS);
    merged_periods.drain(..excess_count);

    LivePeriods {
        can_continue_last_period: live_periods.can_continue_last_period
            && !merged_periods.is_empty(),
        periods: merged_periods,
    }
}

/// `is_last_period_open`: the running program reads now, thus the last period
/// has no end yet
pub(crate) fn is_in_live_period(
    live_periods: &LivePeriods,
    time: i64,
    is_last_period_open: bool,
) -> bool {
    let last_index = live_periods.periods.len().checked_sub(1);

    live_periods
        .periods
        .iter()
        .enumerate()
        .any(|(index, period)| {
            time >= period.started_at
                && (time <= period.ended_at || (is_last_period_open && Some(index) == last_index))
        })
}
