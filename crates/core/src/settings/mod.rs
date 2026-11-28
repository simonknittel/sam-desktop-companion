//! The settings of the desktop companion: the SAM address, the settings
//! folder of each SAM address, the settings file with the runtime id, the
//! lock of the single copy and the diagnostics log

mod address;
mod diagnostics_log;
mod file;
mod folder;

#[cfg(test)]
mod tests;

pub use address::{BASE_URL_VARIABLE, DEFAULT_BASE_URL, SamAddress, SamAddressError};
pub use diagnostics_log::{DiagnosticsLog, DiagnosticsLogError, start_diagnostics_log};
pub use file::{LoadedSettings, Settings, SettingsFile, SettingsProblem, WindowPlacement};
pub use folder::{SettingsFolder, SettingsFolderError, SingleCopyLock, SingleCopyLockError};
