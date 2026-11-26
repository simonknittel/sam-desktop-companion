//! The local access layer of the desktop companion: what leaves the computer
//! (see "Local access layer" of the concept)

mod layer;
mod live_periods;
mod storage;

#[cfg(test)]
mod tests;

pub use layer::{
    CapabilityRuleSummary, EntryTimeRange, LocalAccessEntry, LocalAccessLayer, ReadingEnd,
    RelayUploadState, find_time_range,
};
pub use live_periods::LIVE_PERIOD_HEARTBEAT_INTERVAL;
pub(crate) use live_periods::LIVE_PERIOD_RETENTION_MILLISECONDS;
pub use storage::{InvalidCitizenIdError, LoadProblem};
