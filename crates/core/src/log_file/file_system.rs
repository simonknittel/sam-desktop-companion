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

/// The log files of a game folder
#[derive(Debug, Default)]
pub struct LogFileListing {
    /// Sorted by their path
    pub files: Vec<FileSystemLogFile>,
    /// The files whose directory entry or metadata could not be read. Like
    /// the walk of the browser runtime, the listing skips them.
    pub failed_file_count: usize,
}

impl LogFileListing {
    fn add(&mut self, file: io::Result<Option<FileSystemLogFile>>) {
        match file {
            Ok(file) => self.files.extend(file),
            Err(_) => self.failed_file_count += 1,
        }
    }
}

/// `None` when the file is missing or is not a file
fn to_log_file(
    path: PathBuf,
    metadata: io::Result<fs::Metadata>,
) -> io::Result<Option<FileSystemLogFile>> {
    let metadata = match metadata {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    FileSystemLogFile::from_metadata(path, &metadata).map(Some)
}

/// On Windows, the metadata of a directory entry comes from the listing of
/// the folder, thus the program does not open each backup at each read. This
/// metadata can have an old size for a file that is open for write, but the
/// game never writes a backup again. The metadata of a directory entry does
/// not follow a symbolic link.
fn read_backup(entry: &fs::DirEntry) -> io::Result<Option<FileSystemLogFile>> {
    let path = entry.path();
    let metadata = entry.metadata().and_then(|metadata| {
        if metadata.is_symlink() {
            fs::metadata(&path)
        } else {
            Ok(metadata)
        }
    });
    to_log_file(path, metadata)
}

/// The log files of a game folder (for example `LIVE`): `Game.log` and the
/// `.log` files in `logbackups/`. A missing file or folder is no error,
/// because the game makes them at its first start.
pub fn list_log_files(game_folder: &Path) -> io::Result<LogFileListing> {
    let mut listing = LogFileListing::default();
    let live_log_file = game_folder.join(LIVE_LOG_FILE_NAME);
    let live_metadata = fs::metadata(&live_log_file);
    listing.add(to_log_file(live_log_file, live_metadata));

    let backup_entries = match fs::read_dir(game_folder.join(BACKUP_FOLDER_NAME)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(listing),
        Err(error) => return Err(error),
    };
    for entry in backup_entries {
        let Ok(entry) = entry else {
            // The entries after the error are not known
            listing.failed_file_count += 1;
            break;
        };
        if !entry
            .file_name()
            .to_string_lossy()
            .ends_with(LOG_FILE_EXTENSION)
        {
            continue;
        }
        listing.add(read_backup(&entry));
    }

    listing
        .files
        .sort_by(|first, second| first.path.cmp(&second.path));
    Ok(listing)
}
