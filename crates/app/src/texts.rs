//! The German texts of the states of the library, with the terms of the
//! sharing popover of SAM. A text that talks about the browser in the popover
//! has its own text here.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Local, Utc};
use companion_core::channel::{ChannelCloseReason, ChannelState, ChannelStatus};
use companion_core::login::{
    AuthorizationError, CredentialStoreProblem, LogOutError, LoginError, SamRequestError,
    TokenRequestError,
};
use companion_core::protocol::RelayCloseReason;
use companion_core::runtime::{
    LogEntryTypeCategory, OlderEntriesError, RuntimeProblem, RuntimeSnapshot, RuntimeStatus,
    UploadSummary,
};

use crate::PROGRAM_NAME;
use crate::companion::FolderSelectionProblem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteTone {
    Info,
    Success,
    Warning,
    Error,
}

/// SAM or the relay refused the access of the user
pub const ACCESS_DENIED_TEXT: &str = "Das Relay hat die Verbindung abgelehnt. Entweder fehlt dir die Berechtigung, oder dein Account ist gesperrt.";

pub const SESSION_ENDED_TEXT: &str = "Deine Anmeldung bei SAM ist abgelaufen. Melde dich neu an.";

pub const NOT_RUNNING_TEXT: &str =
    "Die Runtime läuft gerade nicht. Starte sie, um ältere Einträge hochzuladen.";

pub const SETTINGS_NOT_SAVED_TEXT: &str =
    "Die Einstellungen des SAM Desktop Companions konnten nicht gespeichert werden.";

pub const INSTALLATION_FOLDER_HINT_TEXT: &str = "Wähle den Ordner, in dem Star Citizen installiert ist, zum Beispiel …\\Roberts Space Industries\\StarCitizen. Jeder Ordner darin funktioniert auch, zum Beispiel LIVE. Der SAM Desktop Companion liest die Logs aller Kanäle darin, zum Beispiel LIVE und PTU.";

pub const RELAY_NOT_AVAILABLE_TEXT: &str =
    "Der Desktop Companion ist nicht mit dem Relay verbunden und kann nichts hochladen.";

pub fn runtime_status_text(status: RuntimeStatus) -> &'static str {
    match status {
        RuntimeStatus::Stopped => "Gestoppt",
        RuntimeStatus::Starting => "Wird gestartet …",
        RuntimeStatus::Reading => "Läuft",
    }
}

/// The short state of the connection to the relay
pub fn connection_text(channel: &ChannelState, status: RuntimeStatus) -> &'static str {
    match channel.status {
        ChannelStatus::Idle if status == RuntimeStatus::Stopped => "Nicht verbunden",
        ChannelStatus::Idle | ChannelStatus::Connecting => "Wird verbunden …",
        ChannelStatus::Connected => "Verbunden",
        ChannelStatus::WaitingForReconnect => "Wird gleich neu verbunden …",
        // The note of the close reason tells why
        ChannelStatus::Ended if channel.close_reason == Some(ChannelCloseReason::NoRelay) => {
            "Nur auf diesem Rechner"
        }
        ChannelStatus::Ended => "Getrennt",
    }
}

/// The reason of a refusal or a close while the channel is not connected
pub fn shown_close_reason(channel: &ChannelState) -> Option<ChannelCloseReason> {
    (channel.status != ChannelStatus::Connected)
        .then_some(channel.close_reason)
        .flatten()
}

/// Why the app or the relay refused or closed the connection
pub fn close_reason_note(reason: ChannelCloseReason) -> (NoteTone, &'static str) {
    match reason {
        ChannelCloseReason::Relay(reason) => match reason {
            RelayCloseReason::TokenNotValid => (
                NoteTone::Info,
                "Die Anmeldung beim Relay ist abgelaufen. Die Verbindung wird neu aufgebaut.",
            ),
            RelayCloseReason::UpdateNecessary => (
                NoteTone::Warning,
                "Diese Version des Desktop Companion ist zu alt. Hole dir eine neue Version, um wieder hochzuladen.",
            ),
            RelayCloseReason::ProtocolVersionTooNew => (
                NoteTone::Error,
                "Das Relay unterstützt diese Version des Desktop Companion noch nicht. Versuche es später erneut.",
            ),
            RelayCloseReason::RelayServiceRestart => (
                NoteTone::Info,
                "Das Relay startet gerade neu. Die Verbindung wird gleich wieder aufgebaut.",
            ),
            RelayCloseReason::TooManyErrors => (
                NoteTone::Info,
                "Das Relay hat die Verbindung wegen zu vieler Fehler getrennt.",
            ),
            RelayCloseReason::TooManyRuntimes => (
                NoteTone::Error,
                "Es sind zu viele deiner Runtimes verbunden. Stoppe zuerst eine andere.",
            ),
            RelayCloseReason::AccessDenied => (NoteTone::Error, ACCESS_DENIED_TEXT),
            RelayCloseReason::ProgramTurnedOff => (
                NoteTone::Error,
                "Das Remote Control Program ist derzeit abgeschaltet.",
            ),
            RelayCloseReason::Replaced => (
                NoteTone::Info,
                "Dieser Desktop Companion ist inzwischen über eine neue Verbindung verbunden.",
            ),
            RelayCloseReason::HeartbeatMissing => {
                (NoteTone::Info, "Die Verbindung war unterbrochen.")
            }
        },
        ChannelCloseReason::NoRelay => (
            NoteTone::Info,
            "In dieser Umgebung gibt es kein Relay. Es wird nichts hochgeladen oder geteilt.",
        ),
        ChannelCloseReason::SessionEnded => (NoteTone::Warning, SESSION_ENDED_TEXT),
    }
}

pub fn runtime_problem_text(problem: RuntimeProblem) -> &'static str {
    match problem {
        RuntimeProblem::NoInstallationFolder => "Wähle zuerst den Star-Citizen-Ordner aus.",
        RuntimeProblem::LocalAccessNotLoaded => {
            "Deine Einstellungen der Typen konnten nicht gelesen werden. Alle Typen sind aus. Die nächste Änderung speichert sie neu."
        }
        RuntimeProblem::LocalAccessNotSaved => {
            "Deine Einstellungen konnten nicht gespeichert werden. Die Änderung wurde zurückgenommen."
        }
    }
}

pub fn older_entries_error_text(error: OlderEntriesError) -> &'static str {
    match error {
        OlderEntriesError::NotRunning => NOT_RUNNING_TEXT,
        OlderEntriesError::RelayNotAvailable => RELAY_NOT_AVAILABLE_TEXT,
        OlderEntriesError::ReadFailed => "Die Log-Dateien konnten nicht gelesen werden.",
        OlderEntriesError::TooManyEntries => {
            "Der Zeitraum enthält zu viele Einträge. Wähle einen kürzeren Zeitraum."
        }
        OlderEntriesError::RelayCheckFailed => {
            "Es konnte nicht geprüft werden, welche Einträge schon hochgeladen sind. Versuche es erneut."
        }
        OlderEntriesError::Expired => {
            "Die Anzahl hat sich geändert. Zähle die Einträge neu und bestätige noch einmal."
        }
    }
}

/// The full path, also for a folder that cannot be read
pub fn folder_text(path: Option<&Path>) -> String {
    match path {
        None => "Nicht ausgewählt".to_owned(),
        Some(path) => path.display().to_string(),
    }
}

/// The names of the channel folders, for example `LIVE, PTU`
pub fn channel_folders_text(channel_folders: &[PathBuf]) -> String {
    if channel_folders.is_empty() {
        return "Keine".to_owned();
    }
    channel_folders
        .iter()
        .filter_map(|folder| folder.file_name())
        .map(|name| name.to_string_lossy())
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn folder_selection_problem_text(problem: FolderSelectionProblem) -> &'static str {
    match problem {
        FolderSelectionProblem::DialogNotOpened => {
            "Der Dialog zur Auswahl des Ordners konnte nicht geöffnet werden."
        }
        FolderSelectionProblem::NoInstallationFolder => {
            "In diesem Ordner ist Star Citizen nicht installiert. Wähle den Ordner StarCitizen, zum Beispiel …\\Roberts Space Industries\\StarCitizen, oder einen Ordner darin."
        }
    }
}

/// The types that are on, from the newest version of each type
pub fn log_entry_type_count_text(categories: &[LogEntryTypeCategory]) -> String {
    let types = categories.iter().flat_map(|category| &category.types);
    let on_count = types.clone().filter(|rule| rule.is_on).count();
    format!("{} von {}", on_count, types.count())
}

/// A count with the thousands separator of German
pub fn format_count(count: u64) -> String {
    let digits = count.to_string();
    let mut formatted = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push('.');
        }
        formatted.push(digit);
    }
    formatted
}

pub fn entry_count_text(count: u64) -> String {
    match count {
        1 => "1 Eintrag".to_owned(),
        _ => format!("{} Einträge", format_count(count)),
    }
}

/// The entries since the start of the program
pub fn upload_summary_text(summary: &UploadSummary) -> String {
    match summary.last_upload_at {
        None => "Noch keine".to_owned(),
        Some(last_upload_at) => format!(
            "{}, zuletzt um {}",
            entry_count_text(summary.entry_count),
            format_local_time(last_upload_at)
        ),
    }
}

fn format_local_time(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%H:%M").to_string()
}

/// The tooltip of the tray icon. Without a runtime, the login tells the
/// state.
pub fn tray_tooltip(snapshot: Option<&RuntimeSnapshot>, is_signed_in: bool) -> String {
    let state = match snapshot {
        _ if !is_signed_in => "Nicht angemeldet",
        None => "Wird vorbereitet …",
        Some(snapshot) => match snapshot.status {
            RuntimeStatus::Reading if snapshot.channel.status == ChannelStatus::Connected => {
                "Läuft und ist verbunden"
            }
            RuntimeStatus::Reading | RuntimeStatus::Starting => {
                match shown_close_reason(&snapshot.channel) {
                    Some(_) => "Läuft, aber lädt nichts hoch",
                    None => "Läuft, wird verbunden …",
                }
            }
            RuntimeStatus::Stopped => "Gestoppt",
        },
    };
    format!("{PROGRAM_NAME}: {state}")
}

pub fn login_error_text(error: &LoginError) -> &'static str {
    match error {
        LoginError::AlreadySignedIn | LoginError::Replaced => "Du bist schon angemeldet.",
        LoginError::Request(error)
        | LoginError::TokenRequest(TokenRequestError::Request(error)) => {
            sam_request_error_text(*error)
        }
        LoginError::RandomNotAvailable(_) | LoginError::ListenerNotAvailable => {
            "Die Anmeldung konnte auf diesem Rechner nicht gestartet werden. Starte den SAM Desktop Companion neu und versuche es erneut."
        }
        LoginError::TimedOut => "Die Anmeldung hat zu lange gedauert. Versuche es erneut.",
        LoginError::Authorization(AuthorizationError::AccessDenied) => {
            "Du hast den Zugriff im Browser nicht erlaubt."
        }
        LoginError::Authorization(_)
        | LoginError::TokenRequest(TokenRequestError::InvalidGrant | TokenRequestError::Refused) => {
            "SAM hat die Anmeldung abgelehnt. Versuche es erneut."
        }
    }
}

pub fn sam_request_error_text(error: SamRequestError) -> &'static str {
    match error {
        SamRequestError::NotReachable => "SAM ist nicht erreichbar. Versuche es später erneut.",
        SamRequestError::TemporarilyUnavailable => {
            "SAM ist gerade nicht verfügbar. Versuche es später erneut."
        }
        SamRequestError::AnswerNotValid => {
            "SAM hat unerwartet geantwortet. Versuche es später erneut."
        }
    }
}

pub fn log_out_error_text(error: LogOutError) -> &'static str {
    match error {
        LogOutError::NotRevoked => {
            "Du bist abgemeldet, aber SAM hat das nicht bestätigt. Entferne die Anmeldung bei Bedarf in SAM im Sharing-Popover unter „Runtimes“ › „Desktop Companion“."
        }
        LogOutError::NotRemoved => {
            "Du bist abgemeldet, aber die Anmeldung konnte nicht aus dem Schlüsselbund des Systems entfernt werden."
        }
    }
}

pub fn credential_store_problem_text(problem: CredentialStoreProblem) -> &'static str {
    match problem {
        CredentialStoreProblem::NotAvailable => {
            "Der Schlüsselbund des Systems ist nicht verfügbar. Deine Anmeldung gilt nur, bis du den SAM Desktop Companion beendest."
        }
        CredentialStoreProblem::NotSaved => {
            "Der Schlüsselbund des Systems hat deine Anmeldung nicht gespeichert. Sie gilt nur, bis du den SAM Desktop Companion beendest."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channel(status: ChannelStatus, close_reason: Option<ChannelCloseReason>) -> ChannelState {
        ChannelState {
            status,
            close_reason,
            queued_entry_count: 0,
        }
    }

    #[test]
    fn the_connection_tells_why_nothing_goes_up() {
        let no_relay = channel(ChannelStatus::Ended, Some(ChannelCloseReason::NoRelay));
        assert_eq!(
            connection_text(&no_relay, RuntimeStatus::Reading),
            "Nur auf diesem Rechner"
        );
        assert_eq!(shown_close_reason(&no_relay), no_relay.close_reason);

        let update = ChannelCloseReason::Relay(RelayCloseReason::UpdateNecessary);
        let ended = channel(ChannelStatus::Ended, Some(update));
        assert_eq!(connection_text(&ended, RuntimeStatus::Reading), "Getrennt");
        assert_eq!(close_reason_note(update).0, NoteTone::Warning);

        // A `welcome` removes the reason, and a reason of an earlier
        // connection does not show while the channel is connected
        let connected = channel(ChannelStatus::Connected, Some(update));
        assert_eq!(shown_close_reason(&connected), None);

        let idle = channel(ChannelStatus::Idle, None);
        assert_eq!(
            connection_text(&idle, RuntimeStatus::Stopped),
            "Nicht verbunden"
        );
        assert_eq!(
            connection_text(&idle, RuntimeStatus::Starting),
            "Wird verbunden …"
        );
    }

    #[test]
    fn counts_have_the_thousands_separator() {
        assert_eq!(entry_count_text(1), "1 Eintrag");
        assert_eq!(entry_count_text(999), "999 Einträge");
        assert_eq!(entry_count_text(1_234_567), "1.234.567 Einträge");
    }
}
