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
use std::time::{Duration, SystemTime};

use super::reader::LogFile;

pub const LIVE_LOG_FILE_NAME: &str = "Game.log";
pub const BACKUP_FOLDER_NAME: &str = "logbackups";
const LOG_FILE_EXTENSION: &str = ".log";

/// The launcher writes this file into each environment folder. An
/// environment folder of a game that never started has no `Game.log` yet.
const BUILD_MANIFEST_FILE_NAME: &str = "build_manifest.id";

/// The name of the installation folder in the folder of the launcher
/// (`Roberts Space Industries`)
const INSTALLATION_FOLDER_NAME: &str = "StarCitizen";

/// The interval of the reads of the log folder, like
/// `LOG_FOLDER_READ_INTERVAL_MILLISECONDS` of the browser runtime
pub const LOG_FOLDER_READ_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSystemLogFile {
    path: PathBuf,
    environment_folder: PathBuf,
    size: u64,
    modified: SystemTime,
}

impl FileSystemLogFile {
    /// Reads the size and the time of the last change of the file
    pub fn from_path(path: PathBuf, environment_folder: PathBuf) -> io::Result<Self> {
        let metadata = fs::metadata(&path)?;
        Self::from_metadata(path, environment_folder, &metadata)
    }

    fn from_metadata(
        path: PathBuf,
        environment_folder: PathBuf,
        metadata: &fs::Metadata,
    ) -> io::Result<Self> {
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
            path,
            environment_folder,
        })
    }
}

impl LogFile for FileSystemLogFile {
    fn path(&self) -> &Path {
        &self.path
    }

    fn environment_folder(&self) -> &Path {
        &self.environment_folder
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
    environment_folder: &Path,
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
    FileSystemLogFile::from_metadata(path, environment_folder.to_path_buf(), &metadata).map(Some)
}

/// On Windows, the metadata of a directory entry comes from the listing of
/// the folder, thus the program does not open each backup at each read. This
/// metadata can have an old size for a file that is open for write, but the
/// game never writes a backup again. The metadata of a directory entry does
/// not follow a symbolic link.
fn read_backup(
    entry: &fs::DirEntry,
    environment_folder: &Path,
) -> io::Result<Option<FileSystemLogFile>> {
    let path = entry.path();
    let metadata = entry.metadata().and_then(|metadata| {
        if metadata.is_symlink() {
            fs::metadata(&path)
        } else {
            Ok(metadata)
        }
    });
    to_log_file(path, environment_folder, metadata)
}

/// Adds `Game.log` and the `.log` files in `logbackups/` of a channel
/// folder. A missing file or folder is no error, because the game makes them
/// at its first start.
fn add_environment_log_files(
    listing: &mut LogFileListing,
    environment_folder: &Path,
) -> io::Result<()> {
    let live_log_file = environment_folder.join(LIVE_LOG_FILE_NAME);
    let live_metadata = fs::metadata(&live_log_file);
    listing.add(to_log_file(
        live_log_file,
        environment_folder,
        live_metadata,
    ));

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
        listing.add(read_backup(&entry, environment_folder));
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
/// selected folder or its nearest parent folder with at least one channel
/// folder. Thus each folder in the installation folder gives the installation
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::{find_installation_folder, list_log_files};
    use crate::log_file::LogFile;

    static FOLDER_NUMBER: AtomicU32 = AtomicU32::new(0);

    /// A temporary folder that the drop removes
    struct TestFolder(PathBuf);

    impl TestFolder {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "companion-core-file-system-{}-{}",
                std::process::id(),
                FOLDER_NUMBER.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self, relative_path: &str) -> PathBuf {
            self.0.join(relative_path)
        }

        fn write(&self, relative_path: &str) {
            let path = self.path(relative_path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "<2026-11-04T18:03:00.347Z> Log started\r\n").unwrap();
        }

        fn create_folder(&self, relative_path: &str) -> PathBuf {
            let path = self.path(relative_path);
            fs::create_dir_all(&path).unwrap();
            path
        }
    }

    impl Drop for TestFolder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Like the installation of the owner: LIVE and PTU with log files, and
    /// EPTU before the first start of the game
    fn create_installation(root: &TestFolder) -> PathBuf {
        let installation = root.create_folder("Roberts Space Industries/StarCitizen");
        root.create_folder("Roberts Space Industries/RSI Launcher");
        for environment in ["LIVE", "PTU"] {
            let environment_folder = format!("Roberts Space Industries/StarCitizen/{environment}");
            root.write(&format!("{environment_folder}/build_manifest.id"));
            root.write(&format!("{environment_folder}/Game.log"));
            root.write(&format!(
                "{environment_folder}/logbackups/Game Build(1) 04 Nov 26 (18 48 53).log"
            ));
            root.write(&format!("{environment_folder}/USER.cfg"));
            root.create_folder(&format!("{environment_folder}/Bin64"));
        }
        root.write("Roberts Space Industries/StarCitizen/EPTU/build_manifest.id");
        installation
    }

    #[test]
    fn finds_the_installation_folder_from_each_folder_in_it() {
        let root = TestFolder::new();
        let installation = create_installation(&root);

        for selected in [
            "Roberts Space Industries/StarCitizen",
            "Roberts Space Industries/StarCitizen/LIVE",
            "Roberts Space Industries/StarCitizen/LIVE/logbackups",
            "Roberts Space Industries/StarCitizen/PTU/Bin64",
            "Roberts Space Industries/StarCitizen/EPTU",
            "Roberts Space Industries",
        ] {
            assert_eq!(
                find_installation_folder(&root.path(selected)),
                Some(installation.clone()),
                "{selected}"
            );
        }
    }

    #[test]
    fn finds_no_installation_folder_outside_of_an_installation() {
        let root = TestFolder::new();
        create_installation(&root);
        root.write("Documents/Notes/notes.txt");

        for selected in ["Documents/Notes", "Roberts Space Industries/RSI Launcher"] {
            assert_eq!(
                find_installation_folder(&root.path(selected)),
                None,
                "{selected}"
            );
        }
        assert_eq!(find_installation_folder(&root.path("missing folder")), None);
    }

    #[test]
    fn lists_the_log_files_of_all_environment_folders() {
        let root = TestFolder::new();
        let installation = create_installation(&root);

        let listing = list_log_files(&installation).unwrap();
        assert_eq!(
            listing.environment_folders,
            ["EPTU", "LIVE", "PTU"].map(|environment| installation.join(environment))
        );
        assert_eq!(listing.failed_file_count, 0);

        let files: Vec<(PathBuf, PathBuf)> = listing
            .files
            .iter()
            .map(|file| (file.path().to_owned(), file.environment_folder().to_owned()))
            .collect();
        let backup = Path::new("logbackups/Game Build(1) 04 Nov 26 (18 48 53).log");
        let expected: Vec<(PathBuf, PathBuf)> = ["LIVE", "PTU"]
            .into_iter()
            .flat_map(|environment| {
                let environment_folder = installation.join(environment);
                [
                    (
                        environment_folder.join("Game.log"),
                        environment_folder.clone(),
                    ),
                    (environment_folder.join(backup), environment_folder),
                ]
            })
            .collect();
        assert_eq!(files, expected);

        assert!(list_log_files(&installation.join("missing")).is_err());
    }
}
