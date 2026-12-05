//! The log file connector: it reads `Game.log` and the backups of each
//! environment folder of the game, and finds the log entries of the shared
//! patterns. Each entry gets the game environment and the build number of
//! the header of its file. It gives the same matches, lines, times, line
//! numbers, hashes and header values as the TypeScript connector of SAM
//! (principle 11 of the concept).

mod definitions;
mod file_system;
mod header;
mod ip_address_marker;
mod iso_date;
mod javascript_expression;
mod log_entry_hash;
mod patterns;
mod reader;
mod selection;

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
mod reader_tests;
#[cfg(test)]
pub(crate) mod test_support;

pub use definitions::{DefinitionError, LogFileRules};
pub use file_system::find_installation_folder;
pub use header::{HeaderField, HeaderRuleError};
pub use javascript_expression::TranslationError;
pub use log_entry_hash::create_log_entry_hash;
pub use selection::EntryWindow;

pub(crate) use file_system::{
    BUILD_MANIFEST_FILE_NAME, FileSystemLogFile, LIVE_LOG_FILE_NAME, LOG_FOLDER_READ_INTERVAL,
    LogFileListing, list_environment_folders, list_log_files,
};
pub(crate) use header::LogFileHeaderRule;
#[cfg(test)]
pub(crate) use header::ValueCheck;
pub(crate) use reader::{LogFile, LogFileReader, RawMatch};
pub(crate) use selection::{find_oldest_session_start, local_time_to_utc, select_log_files};
