//! The files of the entries of the program on a Linux desktop

use std::fs;
use std::io;
use std::path::Path;

/// The desktop reads the file at any time: a rename never shows a part of
/// the file
pub fn write_by_rename(path: &Path, content: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut temporary_name = path.file_name().unwrap_or_default().to_os_string();
    temporary_name.push(".tmp");
    let temporary_path = path.with_file_name(temporary_name);
    fs::write(&temporary_path, content)?;
    fs::rename(&temporary_path, path)
}

pub fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
