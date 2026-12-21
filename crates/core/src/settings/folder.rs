//! The settings folder of a SAM address and the lock of the single copy

use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use directories::BaseDirs;

use super::address::SamAddress;

/// The folder of the program in the configuration folder of the user
const PROGRAM_FOLDER_NAME: &str = "sam-desktop-companion";

const LOCK_FILE_NAME: &str = "single_copy.lock";

#[derive(Debug, thiserror::Error)]
pub enum SettingsFolderError {
    #[error("the operating system gives no configuration folder of the user")]
    NoConfigurationFolder,
    #[error("the settings folder cannot be made")]
    NotMade(#[source] io::Error),
}

#[derive(Debug, thiserror::Error)]
pub enum SingleCopyLockError {
    #[error("the program runs already for this SAM address")]
    AlreadyRunning,
    #[error("the lock file of the single copy cannot be used")]
    NotUsable(#[source] io::Error),
}

/// The folder of the files of one SAM address: the settings, the files of the
/// local access layer, the lock of the single copy and the diagnostics log.
/// Thus a test with the local stack never changes the data for production.
/// Its `Debug` output does not contain the path, because the path contains
/// the name of the user.
#[derive(Clone, PartialEq, Eq)]
pub struct SettingsFolder {
    path: PathBuf,
}

impl SettingsFolder {
    /// The subfolder of the address in the local configuration folder of the
    /// user (`%LOCALAPPDATA%` on Windows, `$XDG_CONFIG_HOME` or `~/.config`
    /// on Linux). Not the roaming folder of Windows: the runtime id and the
    /// lock belong to one computer. Makes the folder when it does not exist.
    pub fn open(address: &SamAddress) -> Result<Self, SettingsFolderError> {
        let base_folders = BaseDirs::new().ok_or(SettingsFolderError::NoConfigurationFolder)?;
        Self::open_in(
            &base_folders.config_local_dir().join(PROGRAM_FOLDER_NAME),
            address,
        )
    }

    /// The subfolder of the address in a different parent folder, for
    /// example in a test
    pub(crate) fn open_in(
        parent: &Path,
        address: &SamAddress,
    ) -> Result<Self, SettingsFolderError> {
        let path = parent.join(address.folder_name());
        fs::create_dir_all(&path).map_err(SettingsFolderError::NotMade)?;
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Only one copy of the program runs for each settings folder: two copies
    /// would use the same refresh token, and the reuse of a refresh token
    /// revokes the sign-in. The operating system removes the lock when the
    /// program ends, also after a crash.
    pub fn lock_single_copy(&self) -> Result<SingleCopyLock, SingleCopyLockError> {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.path.join(LOCK_FILE_NAME))
            .map_err(SingleCopyLockError::NotUsable)?;
        match file.try_lock() {
            Ok(()) => Ok(SingleCopyLock { _file: file }),
            Err(TryLockError::WouldBlock) => Err(SingleCopyLockError::AlreadyRunning),
            Err(TryLockError::Error(error)) => Err(SingleCopyLockError::NotUsable(error)),
        }
    }
}

impl fmt::Debug for SettingsFolder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SettingsFolder(..)")
    }
}

/// Keep it while the program runs. The drop removes the lock.
#[derive(Debug)]
pub struct SingleCopyLock {
    _file: File,
}
