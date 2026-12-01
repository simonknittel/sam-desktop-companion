//! `USER.cfg` of an environment folder: the lines of the gRPC server of the
//! game ("Enable the server" of `docs/remote-control-program/grpc-interface.md`
//! of SAM). The program reads the lines of each environment folder, and
//! changes the file only on a click of the owner.
//!
//! The rules of the file:
//!
//! - A setting is a line `key=value`. Spaces around `=` are allowed. The
//!   letter case of a key has no effect.
//! - A line that starts with `;`, `--`, `//` or `#` is a comment.
//! - The last line of a key wins.
//! - `true` and `1` turn a switch on.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};

use crate::atomic_file::write_atomically;
use crate::log_file::list_environment_folders;

const USER_CONFIGURATION_FILE_NAME: &str = "USER.cfg";

/// The port of the gRPC server when `USER.cfg` has no valid port, and the
/// port that the program writes
pub(crate) const DEFAULT_GAME_GRPC_PORT: u16 = 2942;

const SERVER_ENABLED_KEY: &str = "grpc.client.server.enabled";
const SERVER_PORT_KEY: &str = "grpc.client.server.port";
const TELEMETRY_ENABLED_KEY: &str = "server.game.telemetry.enabled";

/// The value that the program writes for a switch
const ON_VALUE: &str = "true";

const COMMENT_PREFIXES: [&[u8]; 4] = [b";", b"--", b"//", b"#"];

const BYTE_ORDER_MARK: &[u8] = b"\xEF\xBB\xBF";

/// Far above the size of a normal `USER.cfg`, so that a broken file cannot
/// fill the memory
const MAXIMUM_FILE_BYTES: u64 = 1024 * 1024;

/// A backup copy gets a number when a copy of the same second exists
const MAXIMUM_BACKUP_NAME_ATTEMPTS: u32 = 100;

/// A line that turns on a part of the game
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchLine {
    Missing,
    /// A value that is not `true` or `1`
    Off,
    On,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortLine {
    Missing,
    /// Not a number from 1 to 65535
    NotValid,
    Valid(u16),
}

/// The lines of the gRPC server in `USER.cfg`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrpcServerLines {
    pub server_enabled: SwitchLine,
    pub port: PortLine,
    pub telemetry_enabled: SwitchLine,
}

impl GrpcServerLines {
    const MISSING: Self = Self {
        server_enabled: SwitchLine::Missing,
        port: PortLine::Missing,
        telemetry_enabled: SwitchLine::Missing,
    };

    /// The valid port of the file
    pub fn port(&self) -> Option<u16> {
        match self.port {
            PortLine::Valid(port) => Some(port),
            PortLine::Missing | PortLine::NotValid => None,
        }
    }

    /// The lines that [`enable_grpc_server`] adds or changes, for example
    /// `grpc.client.server.enabled=true`
    pub fn missing_lines(&self) -> Vec<String> {
        server_line_changes(self)
            .into_iter()
            .map(|(line, value)| format!("{}={value}", line.key()))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ServerLine {
    ServerEnabled,
    Port,
    TelemetryEnabled,
}

impl ServerLine {
    const ALL: [Self; 3] = [Self::ServerEnabled, Self::Port, Self::TelemetryEnabled];

    fn key(self) -> &'static str {
        match self {
            Self::ServerEnabled => SERVER_ENABLED_KEY,
            Self::Port => SERVER_PORT_KEY,
            Self::TelemetryEnabled => TELEMETRY_ENABLED_KEY,
        }
    }
}

/// Each line that is missing or not correct, with its new value
fn server_line_changes(lines: &GrpcServerLines) -> Vec<(ServerLine, String)> {
    let mut changes = Vec::new();
    if lines.server_enabled != SwitchLine::On {
        changes.push((ServerLine::ServerEnabled, ON_VALUE.to_owned()));
    }
    if lines.port().is_none() {
        changes.push((ServerLine::Port, DEFAULT_GAME_GRPC_PORT.to_string()));
    }
    if lines.telemetry_enabled != SwitchLine::On {
        changes.push((ServerLine::TelemetryEnabled, ON_VALUE.to_owned()));
    }
    changes
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserConfigurationState {
    /// The environment folder has no `USER.cfg`: the gRPC server of the game
    /// is off
    Missing,
    /// The file cannot be read, or it is larger than 1 MiB
    NotReadable,
    Read(GrpcServerLines),
}

impl UserConfigurationState {
    /// The lines that [`enable_grpc_server`] adds or changes. Empty when the
    /// file cannot be read.
    pub fn missing_lines(&self) -> Vec<String> {
        match self {
            Self::Missing => GrpcServerLines::MISSING.missing_lines(),
            Self::NotReadable => Vec::new(),
            Self::Read(lines) => lines.missing_lines(),
        }
    }
}

/// `USER.cfg` of one environment folder
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EnvironmentUserConfiguration {
    /// The name of the environment folder, for example `LIVE`
    pub(crate) name: String,
    /// It contains the name of the user: do not write it into a log
    pub(crate) folder: PathBuf,
    pub(crate) state: UserConfigurationState,
}

/// A setting line: the key, and the position of the value in the line
/// without the spaces around it
struct Setting<'line> {
    key: &'line [u8],
    value: Range<usize>,
}

fn parse_setting(line: &[u8]) -> Option<Setting<'_>> {
    let trimmed = line.trim_ascii();
    if trimmed.is_empty()
        || COMMENT_PREFIXES
            .iter()
            .any(|prefix| trimmed.starts_with(prefix))
    {
        return None;
    }
    let equals_sign = line.iter().position(|&byte| byte == b'=')?;
    let after_equals_sign = &line[equals_sign + 1..];
    let value_start =
        equals_sign + 1 + (after_equals_sign.len() - after_equals_sign.trim_ascii_start().len());
    let value_end = line.trim_ascii_end().len().max(value_start);
    Some(Setting {
        key: line[..equals_sign].trim_ascii(),
        value: value_start..value_end,
    })
}

/// The lines of the text without `\n`, as ranges of the text. A `\r` of a
/// line end stays in the line: it is a space for the settings.
fn line_ranges(text: &[u8]) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        if start >= text.len() {
            return None;
        }
        let end = text[start..]
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(text.len(), |offset| start + offset);
        let line = start..end;
        start = end + 1;
        Some(line)
    })
}

/// The position of the value of the last line of each key in the text, in
/// the order of `ServerLine::ALL`
#[derive(Default)]
struct ServerSettings([Option<Range<usize>>; 3]);

impl ServerSettings {
    fn value(&self, line: ServerLine) -> Option<Range<usize>> {
        self.0[line as usize].clone()
    }
}

fn find_server_settings(text: &[u8]) -> ServerSettings {
    let mut settings = ServerSettings::default();
    for line in line_ranges(text) {
        let Some(setting) = parse_setting(&text[line.clone()]) else {
            continue;
        };
        let Some(server_line) = ServerLine::ALL.into_iter().find(|server_line| {
            setting
                .key
                .eq_ignore_ascii_case(server_line.key().as_bytes())
        }) else {
            continue;
        };
        settings.0[server_line as usize] =
            Some(line.start + setting.value.start..line.start + setting.value.end);
    }
    settings
}

fn unquoted(value: &[u8]) -> &[u8] {
    value
        .strip_prefix(b"\"")
        .and_then(|inner| inner.strip_suffix(b"\""))
        .unwrap_or(value)
}

fn to_switch_line(value: Option<&[u8]>) -> SwitchLine {
    match value.map(unquoted) {
        None => SwitchLine::Missing,
        Some(value) if value.eq_ignore_ascii_case(ON_VALUE.as_bytes()) || value == b"1" => {
            SwitchLine::On
        }
        Some(_) => SwitchLine::Off,
    }
}

fn to_port_line(value: Option<&[u8]>) -> PortLine {
    let Some(value) = value else {
        return PortLine::Missing;
    };
    std::str::from_utf8(unquoted(value))
        .ok()
        .and_then(|text| text.parse::<u16>().ok())
        .filter(|&port| port != 0)
        .map_or(PortLine::NotValid, PortLine::Valid)
}

fn to_server_lines(text: &[u8], settings: &ServerSettings) -> GrpcServerLines {
    let value = |line: ServerLine| settings.value(line).map(|range| &text[range]);
    GrpcServerLines {
        server_enabled: to_switch_line(value(ServerLine::ServerEnabled)),
        port: to_port_line(value(ServerLine::Port)),
        telemetry_enabled: to_switch_line(value(ServerLine::TelemetryEnabled)),
    }
}

/// The byte order mark of UTF-8 and the rest of the file
pub(super) fn split_byte_order_mark(file: &[u8]) -> (&[u8], &[u8]) {
    match file.strip_prefix(BYTE_ORDER_MARK) {
        Some(text) => (BYTE_ORDER_MARK, text),
        None => (&[], file),
    }
}

/// A file can contain bytes that are not UTF-8, for example in a comment
pub(crate) fn parse_grpc_server_lines(file: &[u8]) -> GrpcServerLines {
    let (_, text) = split_byte_order_mark(file);
    to_server_lines(text, &find_server_settings(text))
}

/// The line end of the file. A file without a line end gets the line end of
/// Windows.
fn line_end_of(text: &[u8]) -> &'static [u8] {
    if text.windows(2).any(|pair| pair == b"\r\n") || !text.contains(&b'\n') {
        b"\r\n"
    } else {
        b"\n"
    }
}

/// The file with the gRPC server and the telemetry on. It changes the value
/// of the last line of each key that is off (or of a port that is not
/// valid), and adds each missing line at the end. All other bytes stay: the
/// other lines, the line ends, a byte order mark and a valid port of the
/// owner. None when the file has all lines.
pub(crate) fn add_grpc_server_lines(file: &[u8]) -> Option<Vec<u8>> {
    let (byte_order_mark, text) = split_byte_order_mark(file);
    let settings = find_server_settings(text);
    let changes = server_line_changes(&to_server_lines(text, &settings));
    if changes.is_empty() {
        return None;
    }

    let mut changed_values: Vec<(Range<usize>, String)> = Vec::new();
    let mut added_lines = Vec::new();
    for (line, value) in changes {
        match settings.value(line) {
            Some(range) => changed_values.push((range, value)),
            None => added_lines.push(format!("{}={value}", line.key())),
        }
    }
    changed_values.sort_by_key(|(range, _)| range.start);

    let mut output = Vec::with_capacity(file.len() + 128);
    output.extend_from_slice(byte_order_mark);
    let mut position = 0;
    for (range, value) in &changed_values {
        output.extend_from_slice(&text[position..range.start]);
        output.extend_from_slice(value.as_bytes());
        position = range.end;
    }
    output.extend_from_slice(&text[position..]);

    if !added_lines.is_empty() {
        let line_end = line_end_of(text);
        if !text.is_empty() && !text.ends_with(b"\n") {
            output.extend_from_slice(line_end);
        }
        for line in added_lines {
            output.extend_from_slice(line.as_bytes());
            output.extend_from_slice(line_end);
        }
    }
    Some(output)
}

/// Reads a small file in full. A larger file gives an error of the kind
/// `InvalidData`.
pub(super) fn read_small_file(path: &Path, maximum_bytes: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(maximum_bytes + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the file is too large",
        ));
    }
    Ok(bytes)
}

/// It reads the file system: run it outside of the async tasks
pub(super) fn read_user_configuration(environment_folder: &Path) -> UserConfigurationState {
    match read_small_file(
        &environment_folder.join(USER_CONFIGURATION_FILE_NAME),
        MAXIMUM_FILE_BYTES,
    ) {
        Ok(file) => UserConfigurationState::Read(parse_grpc_server_lines(&file)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => UserConfigurationState::Missing,
        Err(_) => UserConfigurationState::NotReadable,
    }
}

/// `USER.cfg` of each environment folder of the installation folder, sorted
/// by the path of the folder. Empty when the installation folder cannot be
/// read. It reads the file system: run it outside of the async tasks.
pub(crate) fn check_environment_folders(
    installation_folder: &Path,
) -> Vec<EnvironmentUserConfiguration> {
    list_environment_folders(installation_folder)
        .unwrap_or_default()
        .into_iter()
        .map(|folder| EnvironmentUserConfiguration {
            name: folder
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            state: read_user_configuration(&folder),
            folder,
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum UserConfigurationChange {
    /// The file has all lines. The program did not write it.
    NotNecessary,
    Written {
        /// The name of the copy of the previous file next to it. None for a
        /// new file.
        backup_file_name: Option<String>,
    },
}

/// Turns on the gRPC server and the telemetry in `USER.cfg` of the
/// environment folder (see [`add_grpc_server_lines`]). First it copies an
/// existing file to `USER.cfg.<time>.bak` next to it, then it writes the
/// file atomically. It makes the file when it does not exist, but never the
/// environment folder. It reads the file system: run it outside of the async
/// tasks.
pub(crate) fn enable_grpc_server(
    environment_folder: &Path,
    now: DateTime<Local>,
) -> io::Result<UserConfigurationChange> {
    if !environment_folder.is_dir() {
        return Err(io::Error::from(io::ErrorKind::NotFound));
    }
    let path = environment_folder.join(USER_CONFIGURATION_FILE_NAME);
    let previous = match read_small_file(&path, MAXIMUM_FILE_BYTES) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let Some(content) = add_grpc_server_lines(previous.as_deref().unwrap_or_default()) else {
        return Ok(UserConfigurationChange::NotNecessary);
    };

    let backup_file_name = match &previous {
        Some(file) => Some(write_backup(environment_folder, file, now)?),
        None => None,
    };
    write_atomically(&path, &content)?;
    Ok(UserConfigurationChange::Written { backup_file_name })
}

/// Never replaces a file: a copy of the same second gets a number
fn write_backup(
    environment_folder: &Path,
    file: &[u8],
    now: DateTime<Local>,
) -> io::Result<String> {
    let time = now.format("%Y-%m-%d_%H-%M-%S");
    for number in 1..=MAXIMUM_BACKUP_NAME_ATTEMPTS {
        let file_name = match number {
            1 => format!("{USER_CONFIGURATION_FILE_NAME}.{time}.bak"),
            _ => format!("{USER_CONFIGURATION_FILE_NAME}.{time}-{number}.bak"),
        };
        let path = environment_folder.join(&file_name);
        let mut backup = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(backup) => backup,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let result = backup.write_all(file).and_then(|()| backup.sync_all());
        if let Err(error) = result {
            drop(backup);
            let _ = fs::remove_file(&path);
            return Err(error);
        }
        return Ok(file_name);
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use chrono::{Local, TimeZone as _};

    use super::{
        GrpcServerLines, PortLine, SwitchLine, UserConfigurationChange, UserConfigurationState,
        add_grpc_server_lines, enable_grpc_server, parse_grpc_server_lines,
        read_user_configuration,
    };
    use crate::test_support::TemporaryFolder;

    const COMPLETE: GrpcServerLines = GrpcServerLines {
        server_enabled: SwitchLine::On,
        port: PortLine::Valid(2942),
        telemetry_enabled: SwitchLine::On,
    };

    /// Like the file of the owner, with the byte order mark of an editor
    const OWNER_FILE: &[u8] = b"\xEF\xBB\xBFg_language = english\r\n\r\ngrpc.client.server.enabled = true\r\ngrpc.client.server.port = 2942\r\nserver.game.telemetry.enabled = true\r\n";

    #[test]
    fn reads_the_lines_of_the_server() {
        assert_eq!(parse_grpc_server_lines(OWNER_FILE), COMPLETE);
        assert!(COMPLETE.missing_lines().is_empty());

        // Comments, other spaces, the letter case of a key, quotes, and the
        // last line of a key
        let file = b"-- grpc.client.server.enabled = true\r\n\
            ; server.game.telemetry.enabled = true\n\
            GRPC.Client.Server.Enabled\t=\t1\n\
            grpc.client.server.port=2941\n\
            grpc.client.server.port = \"2943\"  \n\
            server.game.telemetry.enabled = TRUE\n\
            // grpc.client.server.port = 2944\n\
            # server.game.telemetry.enabled = 0";
        assert_eq!(
            parse_grpc_server_lines(file),
            GrpcServerLines {
                server_enabled: SwitchLine::On,
                port: PortLine::Valid(2943),
                telemetry_enabled: SwitchLine::On,
            }
        );
    }

    #[test]
    fn tells_the_lines_that_are_missing_or_off() {
        let lines = parse_grpc_server_lines(
            b"grpc.client.server.enabled = true\r\ngrpc.client.server.enabled = false\r\ngrpc.client.server.port = 0\r\nserver.game.telemetry.enabled\r\n",
        );
        assert_eq!(
            lines,
            GrpcServerLines {
                server_enabled: SwitchLine::Off,
                port: PortLine::NotValid,
                telemetry_enabled: SwitchLine::Missing,
            }
        );
        assert_eq!(
            lines.missing_lines(),
            [
                "grpc.client.server.enabled=true",
                "grpc.client.server.port=2942",
                "server.game.telemetry.enabled=true"
            ]
        );
        assert_eq!(
            UserConfigurationState::Missing.missing_lines(),
            lines.missing_lines()
        );
        assert_eq!(parse_grpc_server_lines(b"").port, PortLine::Missing);
        assert_eq!(
            parse_grpc_server_lines(b"grpc.client.server.port = 65536").port,
            PortLine::NotValid
        );
    }

    #[test]
    fn the_writer_keeps_each_other_byte_and_the_port_of_the_owner() {
        // A comment that is not UTF-8 (Latin-1), a value that is off with a
        // space after it, the port of the owner, and a last line without a
        // line end
        let file = b"\xEF\xBB\xBF; Einstellungen f\xFCr mich\r\ng_language = english\r\ngrpc.client.server.enabled = false \r\ngrpc.client.server.port = 2943\r\nr_DisplayInfo = 3";
        let written = add_grpc_server_lines(file).unwrap();
        assert_eq!(
            written,
            b"\xEF\xBB\xBF; Einstellungen f\xFCr mich\r\ng_language = english\r\ngrpc.client.server.enabled = true \r\ngrpc.client.server.port = 2943\r\nr_DisplayInfo = 3\r\nserver.game.telemetry.enabled=true\r\n"
        );
        assert_eq!(
            parse_grpc_server_lines(&written),
            GrpcServerLines {
                port: PortLine::Valid(2943),
                ..COMPLETE
            }
        );
        assert_eq!(add_grpc_server_lines(&written), None);
        assert_eq!(add_grpc_server_lines(OWNER_FILE), None);
    }

    #[test]
    fn the_writer_uses_the_line_end_of_the_file() {
        assert_eq!(
            add_grpc_server_lines(b"g_language = english\ngrpc.client.server.port = x\n").unwrap(),
            b"g_language = english\ngrpc.client.server.port = 2942\ngrpc.client.server.enabled=true\nserver.game.telemetry.enabled=true\n"
        );
        assert_eq!(
            add_grpc_server_lines(b"").unwrap(),
            b"grpc.client.server.enabled=true\r\ngrpc.client.server.port=2942\r\nserver.game.telemetry.enabled=true\r\n"
        );
    }

    #[test]
    fn enable_grpc_server_makes_a_backup_copy_of_an_existing_file() {
        let folder = TemporaryFolder::new("user-configuration");
        let environment = folder.create_folder("StarCitizen/LIVE");
        let now = Local.with_ymd_and_hms(2026, 12, 1, 18, 30, 5).unwrap();
        let previous = b"g_language = english\r\ngrpc.client.server.port = 2943\r\n";
        fs::write(environment.join("USER.cfg"), previous).unwrap();
        // A copy of the same second
        fs::write(
            environment.join("USER.cfg.2026-12-01_18-30-05.bak"),
            b"older",
        )
        .unwrap();

        assert_eq!(
            enable_grpc_server(&environment, now).unwrap(),
            UserConfigurationChange::Written {
                backup_file_name: Some("USER.cfg.2026-12-01_18-30-05-2.bak".to_owned())
            }
        );
        assert_eq!(
            fs::read(environment.join("USER.cfg.2026-12-01_18-30-05-2.bak")).unwrap(),
            previous
        );
        assert_eq!(
            fs::read(environment.join("USER.cfg.2026-12-01_18-30-05.bak")).unwrap(),
            b"older"
        );
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Read(GrpcServerLines {
                port: PortLine::Valid(2943),
                ..COMPLETE
            })
        );
        // No temporary file stays
        assert_eq!(fs::read_dir(&environment).unwrap().count(), 3);

        assert_eq!(
            enable_grpc_server(&environment, now).unwrap(),
            UserConfigurationChange::NotNecessary
        );
    }

    #[test]
    fn enable_grpc_server_makes_a_missing_file_but_no_folder() {
        let folder = TemporaryFolder::new("user-configuration");
        let environment = folder.create_folder("StarCitizen/PTU");
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Missing
        );

        assert_eq!(
            enable_grpc_server(&environment, Local::now()).unwrap(),
            UserConfigurationChange::Written {
                backup_file_name: None
            }
        );
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Read(COMPLETE)
        );

        let missing_environment = folder.path("StarCitizen/EPTU");
        assert!(enable_grpc_server(&missing_environment, Local::now()).is_err());
        assert!(!missing_environment.exists());
    }
}
