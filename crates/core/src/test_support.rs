//! The helpers of the unit tests of more than one module

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static FOLDER_NUMBER: AtomicU32 = AtomicU32::new(0);

/// A temporary folder that the drop removes
pub(crate) struct TemporaryFolder(PathBuf);

impl TemporaryFolder {
    /// `name` tells the test in the name of the folder
    pub(crate) fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "companion-core-{name}-{}-{}",
            std::process::id(),
            FOLDER_NUMBER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn root(&self) -> &Path {
        &self.0
    }

    pub(crate) fn path(&self, relative_path: &str) -> PathBuf {
        self.0.join(relative_path)
    }

    pub(crate) fn create_folder(&self, relative_path: &str) -> PathBuf {
        let path = self.path(relative_path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    /// Also makes the folder of the file
    pub(crate) fn write(&self, relative_path: &str, content: impl AsRef<[u8]>) -> PathBuf {
        let path = self.path(relative_path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
