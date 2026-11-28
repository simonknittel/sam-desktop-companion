//! The local access layer of the desktop companion: what leaves the computer
//! (see "Local access layer" of the concept)

mod layer;
mod storage;

#[cfg(test)]
mod tests;

pub(crate) use layer::{LocalAccessLayer, RelayUploadState};
pub use storage::InvalidCitizenIdError;
