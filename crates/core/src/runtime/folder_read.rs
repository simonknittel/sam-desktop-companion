//! One read of the installation folder (`logFolderReader.ts` of SAM). It
//! blocks the thread, thus the runtime runs it with `spawn_blocking`.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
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
    pub environment_folders: Vec<PathBuf>,
    /// Of all log files of the installation folder
    pub oldest_session_start: Option<DateTime<Utc>>,
}

/// Reads the log files of all environment folders that can overlap one of the
/// windows. The file names hold the local time of the computer.
pub(crate) fn read_installation_folder(
    folder: &Path,
    reader: &Mutex<LogFileReader>,
    windows: &[EntryWindow],
    stop: &AtomicBool,
) -> io::Result<FolderReadOutput> {
    let LogFileListing {
        environment_folders,
        files,
        failed_file_count: failed_listing_count,
    } = list_log_files(folder)?;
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
    // Only the numbers: a line can contain the handle of a citizen, and a
    // path the name of the user
    if result.stopped_match_count > 0 {
        tracing::warn!(
            stopped_match_count = result.stopped_match_count,
            "the engine stopped tries of the patterns, thus lines can miss their entries"
        );
    }
    if result.skipped_overlong_line_count > 0 {
        tracing::warn!(
            skipped_overlong_line_count = result.skipped_overlong_line_count,
            "lines above the length limit of the relay service gave no entries"
        );
    }

    Ok(FolderReadOutput {
        matches: result.matches,
        newest_log_line_at: result
            .newest_iso_date
            .and_then(|iso_date| DateTime::parse_from_rfc3339(&iso_date).ok())
            .map(|date_time| date_time.with_timezone(&Utc)),
        is_stopped: result.is_stopped,
        failed_file_count: failed_listing_count + result.failed_files.len(),
        log_file_count: files.len(),
        environment_folders,
        oldest_session_start: find_oldest_session_start(&files, &Local),
    })
}
