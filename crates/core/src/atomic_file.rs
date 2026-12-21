//! The write of a file that a reader can read at any time: the files of the
//! settings folder, and the entries of the program on a Linux desktop

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// The temporary file of [`write_atomically`]: in the same folder, because a
/// rename to a different file system is not atomic
const TEMPORARY_FILE_SUFFIX: &str = ".tmp";

/// For the rename of [`write_atomically`]. The app saves the settings on the
/// UI thread, thus all attempts together take less than half a second.
const WRITE_RENAME_ATTEMPTS: u32 = 5;
const WRITE_RENAME_RETRY_DELAY: Duration = Duration::from_millis(100);

/// Does the operation again after an error, because on Windows an antivirus
/// program can lock a new file for a short time. A missing file is not a
/// lock. It blocks the thread.
pub(crate) fn retry_while_locked<Value>(
    attempts: u32,
    delay: Duration,
    mut operation: impl FnMut() -> io::Result<Value>,
) -> io::Result<Value> {
    let mut attempt = 1;
    loop {
        match operation() {
            Err(error) if attempt < attempts && error.kind() != io::ErrorKind::NotFound => {
                attempt += 1;
                thread::sleep(delay);
            }
            result => return result,
        }
    }
}

/// The path of a file in the same folder, for example a temporary file
pub(crate) fn path_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut path = OsString::from(path.as_os_str());
    path.push(suffix);
    PathBuf::from(path)
}

/// Writes a temporary file in the same folder and renames it, thus a crash
/// never leaves a part of the file. Makes the folder when it does not exist.
pub fn write_atomically(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }

    let temporary_path = path_with_suffix(path, TEMPORARY_FILE_SUFFIX);
    let result = File::create(&temporary_path)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| {
            retry_while_locked(WRITE_RENAME_ATTEMPTS, WRITE_RENAME_RETRY_DELAY, || {
                fs::rename(&temporary_path, path)
            })
        });
    if result.is_err() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}
