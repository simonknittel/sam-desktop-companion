//! The settings of the desktop companion: the SAM address, the settings
//! folder of each SAM address, the settings file with the runtime id, the
//! lock of the single copy and the diagnostics log

mod address;
mod diagnostics_log;
mod file;
mod folder;

#[cfg(test)]
mod tests;

pub use address::{DEFAULT_BASE_URL, SamAddress, SamAddressError};
pub(crate) use address::{is_loopback_host, parse_sam_url};
pub use diagnostics_log::{DiagnosticsLog, DiagnosticsLogError, start_diagnostics_log};
pub use file::{JsonFileProblem, LoadedSettings, Settings, SettingsFile, WindowPlacement};
pub use folder::{SettingsFolder, SettingsFolderError, SingleCopyLock, SingleCopyLockError};
