//! The local access layer of the desktop companion: what leaves the computer
//! (see "Local access layer" of the concept)

mod layer;
mod storage;

#[cfg(test)]
mod tests;

pub(crate) use layer::{LocalAccessLayer, RelayUploadState};
pub(crate) use storage::InvalidCitizenIdError;
pub(crate) use storage::is_valid_citizen_id;
