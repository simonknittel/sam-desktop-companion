//! The JSON files of the settings folder: the settings and the files of the
//! local access layer. A file of a different version is not valid: its
//! structure can be different.

use std::io;
use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::atomic_file::write_atomically;
use crate::text_file::read_small_file;

/// A file that the program cannot use. The program then uses the defaults,
/// and the next save replaces the file.
#[derive(Debug, thiserror::Error)]
pub enum JsonFileProblem {
    /// Also a file above the maximum size
    #[error("the file cannot be read")]
    Unreadable(#[source] io::Error),
    #[error("the file is not valid JSON of the expected structure")]
    InvalidJson(#[source] serde_json::Error),
    /// Also a file of a different version
    #[error("the file has a value that is not valid: {0}")]
    InvalidValue(&'static str),
    #[error("the file cannot be written")]
    NotWritten(#[source] io::Error),
}

/// `None` when there is no file. The maximum size makes sure that a broken
/// file cannot fill the memory.
pub(crate) fn read<Stored: DeserializeOwned>(
    path: &Path,
    maximum_bytes: u64,
) -> Result<Option<Stored>, JsonFileProblem> {
    let bytes = match read_small_file(path, maximum_bytes) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(JsonFileProblem::Unreadable(error)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(JsonFileProblem::InvalidJson)
}

pub(crate) fn write<Stored: Serialize>(path: &Path, stored: &Stored) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(stored).map_err(io::Error::other)?;
    write_atomically(path, &bytes)
}
