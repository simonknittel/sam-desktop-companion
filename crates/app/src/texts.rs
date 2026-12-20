//! The German texts of the states of the library, with the terms of the
//! sharing popover of SAM. A text that talks about the browser in the popover
//! has its own text here.

use companion_core::channel::{ChannelCloseReason, ChannelState, ChannelStatus};
use companion_core::grpc::{GrpcConnection, PassphraseNotValidError};
use companion_core::login::{
    AuthorizationError, CredentialStoreProblem, LogOutError, LoginError, SamRequestError,
    TokenRequestError,
};
use companion_core::protocol::RelayCloseReason;
use companion_core::runtime::{LogEntryTypeCategory, OlderEntriesError, RuntimeProblem};
use companion_core::update::ReleaseVersion;

use crate::PROGRAM_NAME;
use crate::companion::{ConnectionState, FolderSelectionProblem, PreparationProblem};
use crate::updater::CheckResult;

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

pub const SETTINGS_NOT_SAVED_TEXT: &str =
    "Die Einstellungen des SAM Desktop Companions konnten nicht gespeichert werden.";

pub const INSTALLATION_FOLDER_HINT_TEXT: &str = "Wähle den Ordner, in dem Star Citizen installiert ist, zum Beispiel: C:\\Program Files\\Roberts Space Industries\\StarCitizen.";

pub const RELAY_NOT_AVAILABLE_TEXT: &str =
    "Der Desktop Companion ist nicht mit dem Relay verbunden und kann nichts hochladen.";

pub fn preparation_problem_text(problem: PreparationProblem) -> &'static str {
    match problem {
        PreparationProblem::NotReachable => {
            "SAM ist gerade nicht erreichbar. Der Desktop Companion versucht es gleich erneut."
        }
        PreparationProblem::AccessDenied => ACCESS_DENIED_TEXT,
        PreparationProblem::NotStarted => {
            "Die Runtime konnte nicht gestartet werden. Starte den SAM Desktop Companion neu."
        }
    }
}

/// The reason of a refusal or a close while the channel is not connected
pub fn shown_close_reason(channel: &ChannelState) -> Option<ChannelCloseReason> {
    (channel.status != ChannelStatus::Connected)
        .then_some(channel.close_reason)
        .flatten()
}

/// The note in the window, and the title of the notification of the operating
/// system
pub const UPDATE_NECESSARY_TEXT: &str = "Update für den SAM Desktop Companion erforderlich";

/// Why the app or the relay refused or closed the connection
pub fn close_reason_note(reason: ChannelCloseReason) -> (NoteTone, &'static str) {
    match reason {
        ChannelCloseReason::Relay(reason) => match reason {
            RelayCloseReason::TokenNotValid => (
                NoteTone::Info,
                "Die Anmeldung beim Relay ist abgelaufen. Die Verbindung wird neu aufgebaut.",
            ),
            RelayCloseReason::UpdateNecessary => (NoteTone::Warning, UPDATE_NECESSARY_TEXT),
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
        RuntimeProblem::LocalAccessNotLoaded => {
            "Deine Einstellungen der Typen, Live-Daten und Aktionen konnten nicht gelesen werden. Darum ist vorerst alles aus. Die nächste Änderung speichert sie neu."
        }
        RuntimeProblem::LocalAccessNotSaved => {
            "Deine Einstellungen konnten nicht gespeichert werden. Die Änderung wurde zurückgenommen."
        }
        RuntimeProblem::ActionLogNotWritten => {
            "Die letzte Aktion aus SAM konnte nicht ins Protokoll auf deinem Rechner geschrieben werden."
        }
    }
}

pub fn older_entries_error_text(error: OlderEntriesError) -> &'static str {
    match error {
        OlderEntriesError::NoInstallationFolder => {
            "Wähle zuerst in den Einstellungen den Star-Citizen-Ordner aus."
        }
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

/// Why the gRPC connector stopped. None while it runs, and for a problem of
/// the passphrase: the part "Verbindung" shows it.
pub fn grpc_connection_problem_text(connection: GrpcConnection) -> Option<&'static str> {
    match connection {
        GrpcConnection::MessageNotValid => Some(
            "Diese Version des SAM Desktop Companions kann die Daten von Star Citizen nicht lesen. Hole dir eine neue Version.",
        ),
        GrpcConnection::Failed => Some(
            "Beim Lesen der Live-Daten ist ein Fehler passiert. Starte den SAM Desktop Companion neu.",
        ),
        GrpcConnection::Stopped
        | GrpcConnection::Connecting
        | GrpcConnection::Connected
        | GrpcConnection::GameNotFound
        | GrpcConnection::GameWithoutPassphrase
        | GrpcConnection::PassphraseMissing
        | GrpcConnection::PassphraseWrong => None,
    }
}

/// The text of the field of the passphrase is not valid
pub fn passphrase_error_text(error: PassphraseNotValidError) -> &'static str {
    match error {
        PassphraseNotValidError::Empty => "Füge zuerst die Passphrase ein.",
        PassphraseNotValidError::TooLong => {
            "Diese Passphrase ist zu lang. Kopiere sie erneut aus Star Citizen."
        }
        PassphraseNotValidError::Character => {
            "Diese Passphrase enthält Zeichen, die Star Citizen nicht annimmt. Kopiere sie erneut aus Star Citizen."
        }
    }
}

/// A count with the thousands separator of German
pub fn format_count(count: usize) -> String {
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

pub fn entry_count_text(count: usize) -> String {
    match count {
        1 => "1 Eintrag".to_owned(),
        _ => format!("{} Einträge", format_count(count)),
    }
}

pub fn connection_state_text(state: ConnectionState) -> &'static str {
    match state {
        ConnectionState::Connected => "Verbunden",
        ConnectionState::Connecting => "Verbindet …",
        ConnectionState::NotConnected => "Nicht verbunden",
    }
}

/// The tooltip of the tray icon: the state of the connection, with the
/// words of the section "Konto". Before the setup, only the program name.
pub fn tray_tooltip(connection_state: Option<ConnectionState>) -> String {
    match connection_state {
        Some(state) => format!("{PROGRAM_NAME}: {}", connection_state_text(state)),
        None => PROGRAM_NAME.to_owned(),
    }
}

pub fn update_available_text(version: ReleaseVersion) -> String {
    format!("Version {version} ist verfügbar.")
}

pub fn update_installation_text(version: ReleaseVersion) -> String {
    format!("Version {version} wird installiert …")
}

/// The first window after an update. This program is the new version.
pub fn updated_text() -> String {
    format!("Aktualisiert auf Version {}.", env!("CARGO_PKG_VERSION"))
}

pub fn update_menu_item_text(version: ReleaseVersion) -> String {
    format!("Auf Version {version} aktualisieren")
}

/// The menu item of the tray icon when the program cannot install the update
pub fn download_menu_item_text(version: ReleaseVersion) -> String {
    format!("Version {version} herunterladen")
}

pub const INSTALLATION_FAILED_TEXT: &str = "Das Update hat nicht geklappt. Lade die neue Version von der Download-Seite herunter und ersetze damit die alte Datei.";

pub fn check_result_text(result: CheckResult) -> &'static str {
    match result {
        CheckResult::UpToDate => "Du hast die neueste Version.",
        CheckResult::Failed => {
            "Die Suche nach Updates hat nicht geklappt. Versuche es später erneut."
        }
    }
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
            "Bei der Anmeldung ist ein Fehler aufgetreten. Versuche es später erneut."
        }
    }
}

pub fn log_out_error_text(error: LogOutError) -> &'static str {
    match error {
        LogOutError::NotRevoked => {
            "Du bist abgemeldet, aber SAM hat das nicht bestätigt. Entferne die Anmeldung bei Bedarf in SAM im Sharing-Popover unter „Runtimes“ › „Desktop Companion“."
        }
        LogOutError::NotRemoved => {
            "Du bist abgemeldet, aber deine Anmeldung ist noch auf diesem Computer gespeichert. Wenn du nach dem nächsten Start wieder angemeldet bist, klicke noch einmal auf „Abmelden“."
        }
    }
}

pub fn credential_store_problem_text(problem: CredentialStoreProblem) -> &'static str {
    match problem {
        CredentialStoreProblem::NotAvailable => {
            "Der Keyring des Systems ist nicht verfügbar. Deine Anmeldung gilt nur, bis du den SAM Desktop Companion beendest."
        }
        CredentialStoreProblem::NotSaved => {
            "Der Keyring des Systems hat deine Anmeldung nicht gespeichert. Sie gilt nur, bis du den SAM Desktop Companion beendest."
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
        }
    }

    #[test]
    fn the_note_tells_why_nothing_goes_up() {
        let no_relay = channel(ChannelStatus::Ended, Some(ChannelCloseReason::NoRelay));
        assert_eq!(shown_close_reason(&no_relay), no_relay.close_reason);

        let update = ChannelCloseReason::Relay(RelayCloseReason::UpdateNecessary);
        assert_eq!(close_reason_note(update).0, NoteTone::Warning);

        // A `welcome` removes the reason, and a reason of an earlier
        // connection does not show while the channel is connected
        let connected = channel(ChannelStatus::Connected, Some(update));
        assert_eq!(shown_close_reason(&connected), None);
    }

    #[test]
    fn counts_have_the_thousands_separator() {
        assert_eq!(entry_count_text(1), "1 Eintrag");
        assert_eq!(entry_count_text(999), "999 Einträge");
        assert_eq!(entry_count_text(1_234_567), "1.234.567 Einträge");
    }
}
