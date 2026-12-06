//! The replacement of the program file with the file of a new release. The
//! new file is in the folder of the program file, thus the rename is
//! atomic. The program never writes into the program file itself.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::atomic_file::path_with_suffix;

/// Antivirus programs can lock a new file for a short time
const RENAME_ATTEMPTS: u32 = 5;
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(500);

/// The previous program can still run for a short time after the start of
/// the new program, and Windows cannot remove the file of a running program
#[cfg(windows)]
const REMOVAL_ATTEMPTS: u32 = 20;
#[cfg(windows)]
const REMOVAL_RETRY_DELAY: Duration = Duration::from_millis(500);

/// The download of a new release, until the replacement. The name tells
/// that the file is a file of the program, thus the start of the program can
/// remove it.
pub(crate) fn download_path(program_file: &Path) -> PathBuf {
    path_with_suffix(program_file, ".update-download")
}

/// Windows: the running program file after the replacement. The next start
/// removes it.
#[cfg(any(windows, test))]
fn previous_program_path(program_file: &Path) -> PathBuf {
    path_with_suffix(program_file, ".update-old")
}

/// Makes a new, empty download file. When a file or a symbolic link with this
/// name exists, for example the download of a different copy of the program,
/// it fails and does not change the file. On Unix, only the user can read
/// and write the file.
pub(crate) async fn create_download_file(path: &Path) -> io::Result<tokio::fs::File> {
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path).await
}

/// Linux: the download gets the permissions of the program file, thus it
/// stays executable. The change uses the open file, not its path, thus a
/// symbolic link cannot send it to a different file.
#[cfg(not(windows))]
pub(crate) fn copy_permissions(program_file: &Path, download_file: &fs::File) -> io::Result<()> {
    download_file.set_permissions(fs::metadata(program_file)?.permissions())
}

/// The SHA-256 of the file on disk, in hexadecimal digits in lowercase
/// letters like `sha256sum`
pub(crate) fn file_sha256(path: &Path) -> io::Result<String> {
    let mut hasher = Sha256::new();
    io::copy(&mut fs::File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

fn rename_with_retries(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match fs::rename(from, to) {
            Err(error) if attempt < RENAME_ATTEMPTS && error.kind() != io::ErrorKind::NotFound => {
                attempt += 1;
                thread::sleep(RENAME_RETRY_DELAY);
            }
            result => return result,
        }
    }
}

/// Replaces `program_file` with `new_file` from the same folder. After an
/// error, `program_file` is the previous program. It blocks the thread.
pub(crate) fn replace_program_file(program_file: &Path, new_file: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        move_aside_and_replace(program_file, new_file)
    }
    // Linux: a rename replaces a running program file, and the running
    // program keeps the previous file
    #[cfg(not(windows))]
    {
        rename_with_retries(new_file, program_file)
    }
}

/// Windows cannot replace or remove the file of a running program, but it
/// can rename it. When the new file cannot take the name, the previous
/// program gets its name again.
#[cfg(any(windows, test))]
fn move_aside_and_replace(program_file: &Path, new_file: &Path) -> io::Result<()> {
    let previous_program = previous_program_path(program_file);
    remove_if_present(&previous_program)?;
    rename_with_retries(program_file, &previous_program)?;
    if let Err(error) = rename_with_retries(new_file, program_file) {
        if let Err(restore_error) = rename_with_retries(&previous_program, program_file) {
            tracing::error!(%restore_error, "the previous program file did not get its name again");
        }
        return Err(error);
    }
    Ok(())
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

/// Removes a download that did not end, for example after a crash, and on
/// Windows the previous program file of an update. Call it at each start,
/// outside of the UI thread: on Windows, it blocks the thread for some
/// seconds while the previous program ends.
pub fn remove_leftover_files(program_file: &Path) -> io::Result<()> {
    remove_if_present(&download_path(program_file))?;
    #[cfg(windows)]
    remove_previous_program(program_file)?;
    Ok(())
}

#[cfg(windows)]
fn remove_previous_program(program_file: &Path) -> io::Result<()> {
    let previous_program = previous_program_path(program_file);
    let mut attempt = 1;
    loop {
        match remove_if_present(&previous_program) {
            Err(_) if attempt < REMOVAL_ATTEMPTS => {
                attempt += 1;
                thread::sleep(REMOVAL_RETRY_DELAY);
            }
            result => return result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TemporaryFolder;

    #[test]
    fn the_previous_program_gets_its_name_again_after_an_error() {
        let folder = TemporaryFolder::new("update-move-aside");
        let program = folder.write("sam-desktop-companion.exe", "version 1");
        let new_file = download_path(&program);

        let missing_new_file = move_aside_and_replace(&program, &new_file).unwrap_err();
        assert_eq!(missing_new_file.kind(), io::ErrorKind::NotFound);
        assert_eq!(fs::read_to_string(&program).unwrap(), "version 1");

        fs::write(&new_file, "version 2").unwrap();
        move_aside_and_replace(&program, &new_file).unwrap();
        assert_eq!(fs::read_to_string(&program).unwrap(), "version 2");
        assert!(previous_program_path(&program).exists());

        fs::write(&new_file, "a download that did not end").unwrap();
        remove_leftover_files(&program).unwrap();
        // Only Windows makes this file. On Linux, a file with this name is
        // not a file of the program.
        assert_eq!(previous_program_path(&program).exists(), cfg!(not(windows)));
        assert!(!new_file.exists());
        assert_eq!(fs::read_to_string(&program).unwrap(), "version 2");
    }
}
