//! The diagnostics log of the program: one file for each day in the settings
//! folder

use tracing::level_filters::LevelFilter;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{InitError, RollingFileAppender, Rotation};
use tracing_subscriber::filter::Targets;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use super::folder::SettingsFolder;

/// A subfolder, because the appender removes the old files of its folder
const LOG_FOLDER_NAME: &str = "diagnostics_log";
const LOG_FILE_PREFIX: &str = "diagnostics";
const LOG_FILE_SUFFIX: &str = "log";

/// The files of the last 7 days with events
const KEPT_LOG_FILE_COUNT: usize = 7;

/// The crates of the program. The events of other crates do not go into the
/// log, because the program cannot make sure that they contain no personal
/// data.
const PROGRAM_CRATES: [&str; 2] = ["companion_core", "sam_desktop_companion"];

#[derive(Debug, thiserror::Error)]
pub enum DiagnosticsLogError {
    #[error("the folder of the diagnostics log cannot be used")]
    Folder(#[source] InitError),
    #[error("a different subscriber of the events is already active")]
    AlreadyStarted,
}

/// Keep it while the program runs. The drop writes the remaining events.
#[derive(Debug)]
pub struct DiagnosticsLog {
    _guard: WorkerGuard,
}

/// Writes the events of `tracing` of the program with the level `INFO` or
/// higher. The events must never contain tokens, raw log lines, handles of
/// citizens or paths of the user.
pub fn start_diagnostics_log(
    folder: &SettingsFolder,
) -> Result<DiagnosticsLog, DiagnosticsLogError> {
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(LOG_FILE_PREFIX)
        .filename_suffix(LOG_FILE_SUFFIX)
        .max_log_files(KEPT_LOG_FILE_COUNT)
        .build(folder.path().join(LOG_FOLDER_NAME))
        .map_err(DiagnosticsLogError::Folder)?;
    let (writer, guard) = tracing_appender::non_blocking(appender);

    let filter = PROGRAM_CRATES
        .iter()
        .fold(Targets::new(), |filter, program_crate| {
            filter.with_target(*program_crate, LevelFilter::INFO)
        })
        .with_default(LevelFilter::OFF);
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(writer),
        )
        .with(filter)
        .try_init()
        .map_err(|_| DiagnosticsLogError::AlreadyStarted)?;

    Ok(DiagnosticsLog { _guard: guard })
}
