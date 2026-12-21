//! The log files of a Star Citizen installation on the file system.
//!
//! The installation folder (for example `…\Roberts Space Industries\StarCitizen`)
//! has one environment folder for each game environment, for example `LIVE`,
//! `PTU`, `EPTU`, `HOTFIX` and `TECH-PREVIEW`. Each environment folder has
//! its own `Game.log` and `logbackups/`.

use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::reader::LogFile;

pub const LIVE_LOG_FILE_NAME: &str = "Game.log";
pub const BACKUP_FOLDER_NAME: &str = "logbackups";
const LOG_FILE_EXTENSION: &str = ".log";

/// The launcher writes this file into each environment folder. An
/// environment folder of a game that never started has no `Game.log` yet.
pub(crate) const BUILD_MANIFEST_FILE_NAME: &str = "build_manifest.id";

/// The name of the installation folder in the folder of the launcher
/// (`Roberts Space Industries`)
const INSTALLATION_FOLDER_NAME: &str = "StarCitizen";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSystemLogFile {
    path: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl FileSystemLogFile {
    /// Reads the size and the time of the last change of the file
    #[cfg(test)]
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

/// The log files of an installation folder
#[derive(Debug, Default)]
pub struct LogFileListing {
    /// Sorted by their path
    pub environment_folders: Vec<PathBuf>,
    /// The files of all environment folders, sorted by their path
    pub files: Vec<FileSystemLogFile>,
    /// The files whose directory entry or metadata could not be read, and the
    /// environment folders whose `logbackups/` could not be read. Like the
    /// walk of the browser runtime, the listing skips them.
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

/// Adds `Game.log` and the `.log` files in `logbackups/` of an environment
/// folder. A missing file or folder is no error, because the game makes them
/// at its first start.
fn add_environment_log_files(
    listing: &mut LogFileListing,
    environment_folder: &Path,
) -> io::Result<()> {
    let live_log_file = environment_folder.join(LIVE_LOG_FILE_NAME);
    let live_metadata = fs::metadata(&live_log_file);
    listing.add(to_log_file(live_log_file, live_metadata));

    let backup_entries = match fs::read_dir(environment_folder.join(BACKUP_FOLDER_NAME)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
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
    Ok(())
}

fn is_environment_folder(folder: &Path) -> bool {
    folder.join(BUILD_MANIFEST_FILE_NAME).is_file() || folder.join(LIVE_LOG_FILE_NAME).is_file()
}

/// The direct subfolders of the installation folder with `build_manifest.id`
/// or `Game.log`, sorted by their path. A missing installation folder is an
/// error.
pub fn list_environment_folders(installation_folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut environment_folders = Vec::new();
    for entry in fs::read_dir(installation_folder)? {
        let path = entry?.path();
        if path.is_dir() && is_environment_folder(&path) {
            environment_folders.push(path);
        }
    }
    environment_folders.sort();
    Ok(environment_folders)
}

/// The installation folder for a folder that the owner selected: the
/// selected folder or its nearest parent folder with at least one
/// environment folder. Thus each folder in the installation folder gives the installation
/// folder, for example `StarCitizen\LIVE\logbackups`. The folder of the
/// launcher (`Roberts Space Industries`) gives its folder `StarCitizen`.
///
/// It reads the file system, also for some seconds on a network drive. Run
/// it outside of the UI thread.
pub fn find_installation_folder(selected_folder: &Path) -> Option<PathBuf> {
    let installation_in_launcher_folder = selected_folder.join(INSTALLATION_FOLDER_NAME);
    let parent_folders = selected_folder.ancestors().skip(1);
    [selected_folder, installation_in_launcher_folder.as_path()]
        .into_iter()
        .chain(parent_folders)
        .find(|folder| {
            list_environment_folders(folder)
                .is_ok_and(|environment_folders| !environment_folders.is_empty())
        })
        .map(Path::to_path_buf)
}

/// The log files of all environment folders of an installation folder. A
/// missing installation folder is an error. An environment folder whose
/// `logbackups/` cannot be read does not hide the files of the other
/// environment folders.
pub fn list_log_files(installation_folder: &Path) -> io::Result<LogFileListing> {
    let environment_folders = list_environment_folders(installation_folder)?;
    let mut listing = LogFileListing::default();
    for environment_folder in &environment_folders {
        if add_environment_log_files(&mut listing, environment_folder).is_err() {
            listing.failed_file_count += 1;
        }
    }

    listing
        .files
        .sort_by(|first, second| first.path.cmp(&second.path));
    listing.environment_folders = environment_folders;
    Ok(listing)
}
