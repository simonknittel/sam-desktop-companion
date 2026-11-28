//! The local access layer of the desktop companion: what leaves the computer
//! (see "Local access layer" of the concept)

mod layer;
mod storage;

#[cfg(test)]
mod tests;

pub(crate) use layer::{
    EntryTimeRange, LocalAccessEntry, LocalAccessLayer, RelayUploadState, find_time_range,
};
pub use storage::InvalidCitizenIdError;
