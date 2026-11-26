//! The log files of a game folder on the file system

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::reader::LogFile;

pub const LIVE_LOG_FILE_NAME: &str = "Game.log";
pub const BACKUP_FOLDER_NAME: &str = "logbackups";
const LOG_FILE_EXTENSION: &str = ".log";

/// The interval of the reads of the log folder, like
/// `LOG_FOLDER_READ_INTERVAL_MILLISECONDS` of the browser runtime
pub const LOG_FOLDER_READ_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSystemLogFile {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl FileSystemLogFile {
    /// Reads the size and the time of the last change of the file
    pub fn from_path(path: PathBuf) -> io::Result<Self> {
        let metadata = fs::metadata(&path)?;
        Self::from_metadata(path, &metadata)
    }

    fn from_metadata(path: PathBuf, metadata: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
            path,
        })
    }
}

impl LogFile for FileSystemLogFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn size(&self) -> u64 {
        self.size
    }

    fn modified(&self) -> SystemTime {
        self.modified
    }

    fn read_bytes(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        // On Windows, `File::open` shares the access for read, write and
        // delete. Thus the game can continue to write `Game.log` and move it
        // into `logbackups/`. Do not open the file with a different share
        // mode.
        let mut file = File::open(&self.path)?;
        file.seek(SeekFrom::Start(range.start))?;
        let mut bytes = Vec::new();
        file.take(range.end.saturating_sub(range.start))
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// `None` when the path is missing or is not a file
fn read_if_file(path: PathBuf) -> io::Result<Option<FileSystemLogFile>> {
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    FileSystemLogFile::from_metadata(path, &metadata).map(Some)
}

/// The log files of a game folder (for example `LIVE`): `Game.log` and the
/// `.log` files in `logbackups/`, sorted by their path. A missing file or
/// folder is no error, because the game makes them at its first start.
pub fn list_log_files(game_folder: &Path) -> io::Result<Vec<FileSystemLogFile>> {
    let mut files = Vec::new();
    files.extend(read_if_file(game_folder.join(LIVE_LOG_FILE_NAME))?);

    let backup_entries = match fs::read_dir(game_folder.join(BACKUP_FOLDER_NAME)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(files),
        Err(error) => return Err(error),
    };
    for entry in backup_entries {
        let entry = entry?;
        if !entry
            .file_name()
            .to_string_lossy()
            .ends_with(LOG_FILE_EXTENSION)
        {
            continue;
        }
        files.extend(read_if_file(entry.path())?);
    }

    files.sort_by(|first, second| first.path.cmp(&second.path));
    Ok(files)
}
