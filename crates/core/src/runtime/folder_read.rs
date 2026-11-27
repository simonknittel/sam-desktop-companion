//! One read of the log folder (`logFolderReader.ts` of SAM). It blocks the
//! thread, thus the runtime runs it with `spawn_blocking`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::{DateTime, Local, Utc};

use super::lock;
use crate::log_file::{
    EntryWindow, FileSystemLogFile, LogFile, LogFileListing, LogFileReader, RawMatch,
    find_oldest_session_start, list_log_files, select_log_files,
};

pub(crate) struct FolderReadOutput {
    /// The matches of the lines that were added since the last read. A match
    /// can come a second time.
    pub matches: Vec<RawMatch>,
    pub newest_log_line_at: Option<DateTime<Utc>>,
    /// The stop flag ended the read before its last file. The next read
    /// continues it.
    pub is_stopped: bool,
    /// The files that the listing or the reader could not read. The next read
    /// tries them again.
    pub failed_file_count: usize,
    pub log_file_count: usize,
    /// Of all log files of the folder
    pub oldest_session_start: Option<DateTime<Utc>>,
}

/// The log files. A missing folder is an error here: for `list_log_files`,
/// it is a folder of the game before its first start.
pub(crate) fn check_log_folder(folder: &Path) -> io::Result<LogFileListing> {
    if !fs::metadata(folder)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    list_log_files(folder)
}

/// Reads the log files that can overlap one of the windows. The file names
/// hold the local time of the computer.
pub(crate) fn read_log_folder(
    folder: &Path,
    reader: &Mutex<LogFileReader>,
    windows: &[EntryWindow],
    stop: &AtomicBool,
) -> io::Result<FolderReadOutput> {
    let LogFileListing {
        files,
        failed_file_count: failed_listing_count,
    } = check_log_folder(folder)?;
    let selected_paths: HashSet<&Path> = windows
        .iter()
        .flat_map(|window| select_log_files(&files, window, &Local))
        .map(|file| file.path())
        .collect();
    let selected_files: Vec<&FileSystemLogFile> = files
        .iter()
        .filter(|file| selected_paths.contains(file.path()))
        .collect();

    let result = lock(reader).read(&selected_files, || stop.load(Ordering::Relaxed));

    Ok(FolderReadOutput {
        matches: result.matches,
        newest_log_line_at: result
            .newest_iso_date
            .and_then(|iso_date| DateTime::parse_from_rfc3339(&iso_date).ok())
            .map(|date_time| date_time.with_timezone(&Utc)),
        is_stopped: result.is_stopped,
        failed_file_count: failed_listing_count + result.failed_files.len(),
        log_file_count: files.len(),
        oldest_session_start: find_oldest_session_start(&files, &Local),
    })
}
