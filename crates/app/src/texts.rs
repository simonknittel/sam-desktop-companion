//! The German texts of the states of the library, with the terms of the
//! sharing popover of SAM. A text that talks about the browser in the popover
//! has its own text here.

use std::path::Path;

use chrono::Local;
use companion_core::channel::{ChannelCloseReason, ChannelState, ChannelStatus};
use companion_core::grpc::{DetectedGame, GrpcConnection, UserConfigurationState};
use companion_core::login::{
    AuthorizationError, CredentialStoreProblem, LogOutError, LoginError, SamRequestError,
    TokenRequestError,
};
use companion_core::protocol::RelayCloseReason;
use companion_core::runtime::{
    GrpcConnectorSnapshot, LogEntryTypeCategory, OlderEntriesError, RuntimeProblem,
    StateCapabilityRule, UserConfigurationWrite,
};

use crate::PROGRAM_NAME;
use crate::companion::{ConnectionState, FolderSelectionProblem, PreparationProblem};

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
    "Die Runtime liest gerade keine Log-Dateien. Versuche es gleich erneut.";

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
        RuntimeProblem::LocalAccessNotLoaded => {
            "Deine Einstellungen der Typen und Spieldaten konnten nicht gelesen werden. Alle Typen und Spieldaten sind aus. Die nächste Änderung speichert sie neu."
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

/// The state capabilities that are on
pub fn state_capability_count_text(capabilities: &[StateCapabilityRule]) -> String {
    let on_count = capabilities.iter().filter(|rule| rule.is_on).count();
    format!("{} von {}", on_count, capabilities.len())
}

/// For example "Verbunden mit LIVE, Build 13220821", or "Spiel nicht
/// gefunden. Nächster Versuch um 18:35" in the time of the computer
pub fn grpc_connection_text(grpc: &GrpcConnectorSnapshot) -> String {
    match grpc.connection {
        GrpcConnection::Stopped => "Gestoppt".to_owned(),
        GrpcConnection::Connecting => "Verbindet …".to_owned(),
        GrpcConnection::Connected => connected_game_text(grpc.game.as_ref()),
        GrpcConnection::GameNotFound => match grpc.next_attempt_at {
            Some(next_attempt_at) => format!(
                "Spiel nicht gefunden. Nächster Versuch um {}",
                next_attempt_at.with_timezone(&Local).format("%H:%M")
            ),
            None => "Spiel nicht gefunden".to_owned(),
        },
        GrpcConnection::MessageNotValid | GrpcConnection::Failed => "Angehalten".to_owned(),
    }
}

/// The environment and the build that the values of the connection get
fn connected_game_text(game: Option<&DetectedGame>) -> String {
    let environment = game.and_then(|game| game.game_environment.as_deref());
    let build = game.and_then(|game| game.game_build.as_deref());
    match (environment, build) {
        (Some(environment), Some(build)) => format!("Verbunden mit {environment}, Build {build}"),
        (Some(environment), None) => format!("Verbunden mit {environment}"),
        (None, Some(build)) => format!("Verbunden mit dem Spiel, Build {build}"),
        (None, None) => "Verbunden mit dem Spiel".to_owned(),
    }
}

/// The note under the connection. None when the text of the connection is
/// enough.
pub fn grpc_connection_note(connection: GrpcConnection) -> Option<(NoteTone, &'static str)> {
    match connection {
        GrpcConnection::GameNotFound => Some((
            NoteTone::Info,
            "Starte Star Citizen mit der gRPC-Schnittstelle (siehe „USER.cfg“). Der Connector versucht es alle 5 Minuten. Nach dem Start des Spiels verbindet „Jetzt verbinden“ sofort.",
        )),
        GrpcConnection::MessageNotValid => Some((
            NoteTone::Error,
            "Eine Nachricht des Spiels passt nicht zu diesem Programm, zum Beispiel nach einem Update des Spiels. Der Connector liest keine Spieldaten mehr, bis du den SAM Desktop Companion neu startest.",
        )),
        GrpcConnection::Failed => Some((
            NoteTone::Error,
            "Der Connector ist mit einem Fehler stehen geblieben. Er liest keine Spieldaten mehr, bis du den SAM Desktop Companion neu startest.",
        )),
        GrpcConnection::Stopped | GrpcConnection::Connecting | GrpcConnection::Connected => None,
    }
}

/// The state of `USER.cfg` of one environment folder
pub fn user_configuration_text(state: &UserConfigurationState) -> String {
    match state {
        UserConfigurationState::Missing => "USER.cfg fehlt".to_owned(),
        UserConfigurationState::NotReadable => "USER.cfg kann nicht gelesen werden".to_owned(),
        UserConfigurationState::Read(lines) => {
            let missing_lines = lines.missing_lines();
            match lines.port() {
                Some(port) if missing_lines.is_empty() => format!("Server an, Port {port}"),
                _ => format!("Zu ändern: {}", missing_lines.join(", ")),
            }
        }
    }
}

/// The note under a `USER.cfg` that the program does not change, with the
/// lines for the owner
pub fn not_readable_user_configuration_note() -> String {
    format!(
        "Der SAM Desktop Companion ändert diese Datei nicht, weil er sie nicht sicher lesen kann, zum Beispiel in UTF-16 oder mit einer Zeile ohne „=“. Trage die Zeilen selbst ein: {}",
        UserConfigurationState::Missing.missing_lines().join(", ")
    )
}

/// The note after "Telemetrie aktivieren"
pub fn user_configuration_write_note(write: &UserConfigurationWrite) -> (NoteTone, String) {
    match write {
        UserConfigurationWrite::Written {
            backup_file_name: Some(backup_file_name),
        } => (
            NoteTone::Success,
            format!(
                "Die Zeilen stehen jetzt in USER.cfg. Die vorherige Datei liegt als {backup_file_name} daneben. Starte Star Citizen neu, damit das Spiel sie liest."
            ),
        ),
        UserConfigurationWrite::Written {
            backup_file_name: None,
        } => (
            NoteTone::Success,
            "USER.cfg ist angelegt. Starte Star Citizen neu, damit das Spiel die Datei liest."
                .to_owned(),
        ),
        UserConfigurationWrite::Failed => (
            NoteTone::Error,
            "USER.cfg konnte nicht geschrieben werden. Prüfe, ob du die Datei ändern darfst."
                .to_owned(),
        ),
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
            "Du bist abgemeldet, aber die Anmeldung konnte nicht aus dem Keyring des Systems entfernt werden."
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
    fn the_connection_names_the_game_of_its_values() {
        let grpc = |game: Option<DetectedGame>| GrpcConnectorSnapshot {
            connection: GrpcConnection::Connected,
            game,
            next_attempt_at: None,
            environments: Vec::new(),
            capabilities: Vec::new(),
        };
        let game = |environment: Option<&str>, build: Option<&str>| DetectedGame {
            address: companion_core::grpc::DEFAULT_GAME_GRPC_ADDRESS,
            game_environment: environment.map(str::to_owned),
            game_build: build.map(str::to_owned),
        };
        assert_eq!(
            grpc_connection_text(&grpc(Some(game(Some("LIVE"), Some("13220821"))))),
            "Verbunden mit LIVE, Build 13220821"
        );
        assert_eq!(
            grpc_connection_text(&grpc(Some(game(None, None)))),
            "Verbunden mit dem Spiel"
        );
        assert_eq!(
            grpc_connection_text(&GrpcConnectorSnapshot {
                connection: GrpcConnection::GameNotFound,
                ..grpc(None)
            }),
            "Spiel nicht gefunden"
        );
    }

    #[test]
    fn the_row_of_an_environment_names_the_missing_lines() {
        use companion_core::grpc::{GrpcServerLines, PortLine, SwitchLine};

        let lines = |port| GrpcServerLines {
            server_enabled: SwitchLine::On,
            port,
            telemetry_enabled: SwitchLine::On,
        };
        assert_eq!(
            user_configuration_text(&UserConfigurationState::Read(lines(PortLine::Valid(2943)))),
            "Server an, Port 2943"
        );
        assert_eq!(
            user_configuration_text(&UserConfigurationState::Read(lines(PortLine::NotValid))),
            "Zu ändern: grpc.client.server.port=2942"
        );
        assert_eq!(
            user_configuration_text(&UserConfigurationState::Read(GrpcServerLines {
                server_enabled: SwitchLine::Off,
                ..lines(PortLine::Missing)
            })),
            "Zu ändern: grpc.client.server.enabled=true, grpc.client.server.port=2942"
        );
    }

    #[test]
    fn counts_have_the_thousands_separator() {
        assert_eq!(entry_count_text(1), "1 Eintrag");
        assert_eq!(entry_count_text(999), "999 Einträge");
        assert_eq!(entry_count_text(1_234_567), "1.234.567 Einträge");
    }
}
