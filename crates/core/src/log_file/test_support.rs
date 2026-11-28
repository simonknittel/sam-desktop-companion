use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::definitions::LogFileRules;
use super::reader::LogFile;

static RULES: LazyLock<Arc<LogFileRules>> =
    LazyLock::new(|| Arc::new(LogFileRules::load().unwrap()));

pub(crate) fn rules() -> Arc<LogFileRules> {
    Arc::clone(&RULES)
}

pub(crate) fn shared_path(relative_path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../shared")
        .join(relative_path)
}

pub(crate) fn read_log_fixture(relative_path: &str) -> Vec<u8> {
    std::fs::read(shared_path("fixtures/log-files").join(relative_path)).unwrap()
}

/// A log file in memory, like a `File` of the browser in the tests of SAM
pub(crate) struct MemoryLogFile {
    path: PathBuf,
    environment_folder: PathBuf,
    bytes: Vec<u8>,
    modified: SystemTime,
}

impl MemoryLogFile {
    /// The path starts with the environment folder, for example `LIVE/Game.log`
    pub fn new(path: &str, bytes: impl Into<Vec<u8>>, modified_seconds: u64) -> Self {
        let path = PathBuf::from(path);
        Self {
            environment_folder: path.iter().take(1).collect(),
            path,
            bytes: bytes.into(),
            modified: UNIX_EPOCH + Duration::from_secs(modified_seconds),
        }
    }

    pub fn live(bytes: impl Into<Vec<u8>>, modified_seconds: u64) -> Self {
        Self::new("LIVE/Game.log", bytes, modified_seconds)
    }
}

impl LogFile for MemoryLogFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn environment_folder(&self) -> &Path {
        &self.environment_folder
    }

    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn modified(&self) -> SystemTime {
        self.modified
    }

    fn read_bytes(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        let end = self.bytes.len().min(range.end as usize);
        let start = end.min(range.start as usize);
        Ok(self.bytes[start..end].to_vec())
    }
}
