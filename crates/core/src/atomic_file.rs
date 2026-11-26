//! The write of a file that a reader can read at any time: the files of the
//! settings folder and the entries of the program on a Linux desktop

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const TEMPORARY_FILE_SUFFIX: &str = ".tmp";

/// The temporary file of [`write_atomically`]: in the same folder, because a
/// rename to a different file system is not atomic
fn get_temporary_path(path: &Path) -> PathBuf {
    let mut temporary_path = OsString::from(path.as_os_str());
    temporary_path.push(TEMPORARY_FILE_SUFFIX);
    PathBuf::from(temporary_path)
}

/// Writes a temporary file in the same folder and renames it, thus a crash
/// never leaves a part of the file. Makes the folder when it does not exist.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }

    let temporary_path = get_temporary_path(path);
    let result = File::create(&temporary_path)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary_path, path));
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}
