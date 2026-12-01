//! `USER.cfg` of an environment folder: the lines of the gRPC server of the
//! game ("Enable the server" of `docs/remote-control-program/grpc-interface.md`
//! of SAM). The program reads the lines of each environment folder, and
//! changes the file only after the confirmation of the owner.
//!
//! The rules of the file:
//!
//! - A setting is a line `key=value`. Spaces around `=` are allowed. The
//!   letter case of a key has no effect.
//! - A line that starts with `;`, `--`, `//` or `#` is a comment. One of
//!   these markers after a space starts a comment at the end of a line, for
//!   example `grpc.client.server.port = 2943 ; my port`.
//! - The last line of a key wins.
//! - `true` and `1` turn a switch on.
//!
//! The program does not change a file that it cannot read safely: a file in
//! UTF-16 (a byte order mark of UTF-16, or a NUL byte), and a file with a
//! key of the gRPC server in a line without `=`, for example
//! `grpc.client.server.port 2943` in the style of the console of the game.
//! The game can possibly read such a line, thus the effect of an added line
//! is not known.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Local};

use crate::atomic_file::write_atomically;
use crate::log_file::list_environment_folders;
use crate::text_file::{read_small_file, split_byte_order_mark};

const USER_CONFIGURATION_FILE_NAME: &str = "USER.cfg";

/// The port of the gRPC server when `USER.cfg` has no valid port, and the
/// port that the program writes
pub(crate) const DEFAULT_GAME_GRPC_PORT: u16 = 2942;

const SERVER_ENABLED_KEY: &str = "grpc.client.server.enabled";
const SERVER_PORT_KEY: &str = "grpc.client.server.port";
const TELEMETRY_ENABLED_KEY: &str = "server.game.telemetry.enabled";

/// The values that the program writes for a switch
const ON_VALUE: &str = "true";
const OFF_VALUE: &str = "false";

const COMMENT_PREFIXES: [&[u8]; 4] = [b";", b"--", b"//", b"#"];

/// Little endian and big endian. The program reads only UTF-8.
const UTF16_BYTE_ORDER_MARKS: [&[u8]; 2] = [b"\xFF\xFE", b"\xFE\xFF"];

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
    /// The valid port of the file
    pub fn port(&self) -> Option<u16> {
        match self.port {
            PortLine::Valid(port) => Some(port),
            PortLine::Missing | PortLine::NotValid => None,
        }
    }

    /// The gRPC server and the telemetry are on. Without a valid port, the
    /// game takes the default port.
    pub fn are_switches_on(&self) -> bool {
        self.server_enabled == SwitchLine::On && self.telemetry_enabled == SwitchLine::On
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
fn changes_to_turn_on(lines: &GrpcServerLines) -> Vec<(ServerLine, String)> {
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

/// Each switch that is on, with the value `false`. A missing switch is off
/// in the game, thus the program does not add it. The port stays.
fn changes_to_turn_off(lines: &GrpcServerLines) -> Vec<(ServerLine, String)> {
    [
        (ServerLine::ServerEnabled, lines.server_enabled),
        (ServerLine::TelemetryEnabled, lines.telemetry_enabled),
    ]
    .into_iter()
    .filter(|(_, switch)| *switch == SwitchLine::On)
    .map(|(line, _)| (line, OFF_VALUE.to_owned()))
    .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserConfigurationState {
    /// The environment folder has no `USER.cfg`: the gRPC server of the game
    /// is off
    Missing,
    /// The file cannot be read, it is larger than 1 MiB, or the program
    /// cannot change it safely (see the rules of the module
    /// `user_configuration`)
    NotReadable,
    Read(GrpcServerLines),
}

impl UserConfigurationState {
    /// See [`GrpcServerLines::are_switches_on`]. False for a file that
    /// cannot be read.
    pub fn is_telemetry_on(&self) -> bool {
        match self {
            Self::Read(lines) => lines.are_switches_on(),
            Self::Missing | Self::NotReadable => false,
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

fn is_comment(text: &[u8]) -> bool {
    COMMENT_PREFIXES
        .iter()
        .any(|prefix| text.starts_with(prefix))
}

/// The end of the line before a comment at its end: a comment marker after
/// a space
fn end_before_comment(line: &[u8]) -> usize {
    (1..line.len())
        .find(|&index| line[index - 1].is_ascii_whitespace() && is_comment(&line[index..]))
        .unwrap_or(line.len())
}

/// A setting line: the key, and the position of the value in the line
/// without the spaces around it and without a comment at the end
struct Setting<'line> {
    key: &'line [u8],
    /// None for a line without `=`. Then the key is the first word of the
    /// line, for example in `grpc.client.server.port 2943`.
    value: Option<Range<usize>>,
}

/// None for an empty line and for a comment
fn parse_setting(line: &[u8]) -> Option<Setting<'_>> {
    let content = &line[..end_before_comment(line)];
    let trimmed = content.trim_ascii();
    if trimmed.is_empty() || is_comment(trimmed) {
        return None;
    }
    let Some(equals_sign) = content.iter().position(|&byte| byte == b'=') else {
        return Some(Setting {
            key: trimmed
                .split(u8::is_ascii_whitespace)
                .next()
                .unwrap_or(trimmed),
            value: None,
        });
    };
    let after_equals_sign = &content[equals_sign + 1..];
    let value_start =
        equals_sign + 1 + (after_equals_sign.len() - after_equals_sign.trim_ascii_start().len());
    let value_end = content.trim_ascii_end().len().max(value_start);
    Some(Setting {
        key: content[..equals_sign].trim_ascii(),
        value: Some(value_start..value_end),
    })
}

/// The lines of the text without their line ends (`\n` or `\r\n`), as
/// ranges of the text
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
        let line_end = if text[start..end].ends_with(b"\r") {
            end - 1
        } else {
            end
        };
        let line = start..line_end;
        start = end + 1;
        Some(line)
    })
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

/// The line end of the file. A file without a line end gets the line end of
/// Windows.
fn line_end_of(text: &[u8]) -> &'static [u8] {
    if text.windows(2).any(|pair| pair == b"\r\n") || !text.contains(&b'\n') {
        b"\r\n"
    } else {
        b"\n"
    }
}

/// A `USER.cfg` that the program can read and change. It can contain bytes
/// that are not UTF-8, for example in a comment.
struct UserConfigurationFile<'file> {
    byte_order_mark: &'file [u8],
    text: &'file [u8],
    /// The position of the value of the last line of each key in the text,
    /// in the order of `ServerLine::ALL`
    values: [Option<Range<usize>>; 3],
}

impl<'file> UserConfigurationFile<'file> {
    /// None for a file that the program cannot change safely (see the rules
    /// of the module)
    fn parse(file: &'file [u8]) -> Option<Self> {
        if UTF16_BYTE_ORDER_MARKS
            .iter()
            .any(|byte_order_mark| file.starts_with(byte_order_mark))
            || file.contains(&0)
        {
            return None;
        }
        let (byte_order_mark, text) = split_byte_order_mark(file);
        let mut values: [Option<Range<usize>>; 3] = Default::default();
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
            let value = setting.value?;
            values[server_line as usize] = Some(line.start + value.start..line.start + value.end);
        }
        Some(Self {
            byte_order_mark,
            text,
            values,
        })
    }

    fn value_range(&self, line: ServerLine) -> Option<Range<usize>> {
        self.values[line as usize].clone()
    }

    fn server_lines(&self) -> GrpcServerLines {
        let value = |line: ServerLine| self.value_range(line).map(|range| &self.text[range]);
        GrpcServerLines {
            server_enabled: to_switch_line(value(ServerLine::ServerEnabled)),
            port: to_port_line(value(ServerLine::Port)),
            telemetry_enabled: to_switch_line(value(ServerLine::TelemetryEnabled)),
        }
    }

    /// The file with the gRPC server and the telemetry on or off. It
    /// changes the value of the last line of each key to change, and adds
    /// each missing line at the end. All other bytes stay: the other lines,
    /// the line ends, the comments at the end of a line, a byte order mark
    /// and a valid port of the owner. None when the file needs no change.
    fn with_grpc_server(&self, is_on: bool) -> Option<Vec<u8>> {
        let lines = self.server_lines();
        let changes = if is_on {
            changes_to_turn_on(&lines)
        } else {
            changes_to_turn_off(&lines)
        };
        if changes.is_empty() {
            return None;
        }

        let mut changed_values: Vec<(Range<usize>, String)> = Vec::new();
        let mut added_lines = Vec::new();
        for (line, value) in changes {
            match self.value_range(line) {
                Some(range) => changed_values.push((range, value)),
                None => added_lines.push(format!("{}={value}", line.key())),
            }
        }
        changed_values.sort_by_key(|(range, _)| range.start);

        let text = self.text;
        let mut output = Vec::with_capacity(self.byte_order_mark.len() + text.len() + 128);
        output.extend_from_slice(self.byte_order_mark);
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
}

/// It reads the file system: run it outside of the async tasks
pub(super) fn read_user_configuration(environment_folder: &Path) -> UserConfigurationState {
    match read_small_file(
        &environment_folder.join(USER_CONFIGURATION_FILE_NAME),
        MAXIMUM_FILE_BYTES,
    ) {
        Ok(file) => UserConfigurationFile::parse(&file)
            .map_or(UserConfigurationState::NotReadable, |file| {
                UserConfigurationState::Read(file.server_lines())
            }),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UserConfigurationChange {
    /// The file has the lines already. The program did not write it.
    NotNecessary,
    Written,
}

/// Turns the gRPC server and the telemetry on or off in `USER.cfg` of the
/// environment folder (see `UserConfigurationFile::with_grpc_server`).
/// First it copies an existing file to `USER.cfg.<time>.bak` next to it,
/// then it writes the file atomically. To turn on, it makes the file when it
/// does not exist, but never the environment folder. A file that the program
/// cannot change safely, or that is larger than 1 MiB, gives an error of the
/// kind `InvalidData`. It reads the file system: run it outside of the async
/// tasks.
pub(crate) fn set_grpc_server(
    environment_folder: &Path,
    is_on: bool,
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
    let file =
        UserConfigurationFile::parse(previous.as_deref().unwrap_or_default()).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "the program cannot change the file safely",
            )
        })?;
    let Some(content) = file.with_grpc_server(is_on) else {
        return Ok(UserConfigurationChange::NotNecessary);
    };

    if let Some(file) = &previous {
        write_backup(environment_folder, file, now)?;
    }
    write_atomically(&path, &content)?;
    Ok(UserConfigurationChange::Written)
}

/// Never replaces a file: a copy of the same second gets a number
fn write_backup(environment_folder: &Path, file: &[u8], now: DateTime<Local>) -> io::Result<()> {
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
        if result.is_err() {
            drop(backup);
            let _ = fs::remove_file(&path);
        }
        return result;
    }
    Err(io::Error::from(io::ErrorKind::AlreadyExists))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::Path;

    use chrono::{Local, TimeZone as _};

    use super::{
        GrpcServerLines, PortLine, SwitchLine, UserConfigurationChange, UserConfigurationFile,
        UserConfigurationState, changes_to_turn_on, check_environment_folders,
        read_user_configuration, set_grpc_server,
    };
    use crate::test_support::TemporaryFolder;

    const COMPLETE: GrpcServerLines = GrpcServerLines {
        server_enabled: SwitchLine::On,
        port: PortLine::Valid(2942),
        telemetry_enabled: SwitchLine::On,
    };

    /// Like the file of the owner, with the byte order mark of an editor
    const OWNER_FILE: &[u8] = b"\xEF\xBB\xBFg_language = english\r\n\r\ngrpc.client.server.enabled = true\r\ngrpc.client.server.port = 2942\r\nserver.game.telemetry.enabled = true\r\n";

    fn read(file: &[u8]) -> GrpcServerLines {
        UserConfigurationFile::parse(file)
            .expect("a file that the program can change")
            .server_lines()
    }

    fn write(file: &[u8], is_on: bool) -> Option<Vec<u8>> {
        UserConfigurationFile::parse(file)
            .expect("a file that the program can change")
            .with_grpc_server(is_on)
    }

    fn turn_on(file: &[u8]) -> Option<Vec<u8>> {
        write(file, true)
    }

    fn turn_off(file: &[u8]) -> Option<Vec<u8>> {
        write(file, false)
    }

    /// The names of the backup copies in the folder, sorted
    fn backup_copies(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".bak"))
            .collect();
        names.sort();
        names
    }

    #[test]
    fn reads_the_lines_of_the_server() {
        assert_eq!(read(OWNER_FILE), COMPLETE);
        assert!(COMPLETE.are_switches_on());
        assert!(changes_to_turn_on(&COMPLETE).is_empty());

        // Comments, other spaces, the letter case of a key, quotes, the last
        // line of a key, and a comment at the end of a line
        let file = b"-- grpc.client.server.enabled = true\r\n\
            ; server.game.telemetry.enabled = true\n\
            GRPC.Client.Server.Enabled\t=\t1\n\
            grpc.client.server.port=2941\n\
            grpc.client.server.port = \"2943\"  ; mein Port\n\
            server.game.telemetry.enabled = TRUE\n\
            // grpc.client.server.port = 2944\n\
            # server.game.telemetry.enabled = 0";
        assert_eq!(
            read(file),
            GrpcServerLines {
                server_enabled: SwitchLine::On,
                port: PortLine::Valid(2943),
                telemetry_enabled: SwitchLine::On,
            }
        );
    }

    #[test]
    fn tells_the_lines_that_are_missing_or_off() {
        let lines = read(
            b"grpc.client.server.enabled = true\r\ngrpc.client.server.enabled = false\r\ngrpc.client.server.port = 0\r\n",
        );
        assert_eq!(
            lines,
            GrpcServerLines {
                server_enabled: SwitchLine::Off,
                port: PortLine::NotValid,
                telemetry_enabled: SwitchLine::Missing,
            }
        );
        let changes: Vec<String> = changes_to_turn_on(&lines)
            .into_iter()
            .map(|(line, value)| format!("{}={value}", line.key()))
            .collect();
        assert_eq!(
            changes,
            [
                "grpc.client.server.enabled=true",
                "grpc.client.server.port=2942",
                "server.game.telemetry.enabled=true"
            ]
        );
        assert!(!lines.are_switches_on());
        assert!(!UserConfigurationState::Missing.is_telemetry_on());
        assert!(UserConfigurationState::Read(COMPLETE).is_telemetry_on());
        // The switches without a valid port: the telemetry is on, but
        // "Telemetrie aktivieren" adds the port
        let without_port = GrpcServerLines {
            port: PortLine::Missing,
            ..COMPLETE
        };
        assert!(UserConfigurationState::Read(without_port).is_telemetry_on());
        assert_eq!(changes_to_turn_on(&without_port).len(), 1);
        assert_eq!(read(b"").port, PortLine::Missing);
        assert_eq!(
            read(b"grpc.client.server.port = 65536").port,
            PortLine::NotValid
        );
    }

    #[test]
    fn the_writer_keeps_each_other_byte_and_the_port_of_the_owner() {
        // A comment that is not UTF-8 (Latin-1), a value that is off with a
        // comment after it, the port of the owner with a comment, and a last
        // line without a line end
        let file = b"\xEF\xBB\xBF; Einstellungen f\xFCr mich\r\ng_language = english\r\ngrpc.client.server.enabled = false // aus \r\ngrpc.client.server.port = 2943 ; mein Port\r\nr_DisplayInfo = 3";
        let written = turn_on(file).unwrap();
        assert_eq!(
            written,
            b"\xEF\xBB\xBF; Einstellungen f\xFCr mich\r\ng_language = english\r\ngrpc.client.server.enabled = true // aus \r\ngrpc.client.server.port = 2943 ; mein Port\r\nr_DisplayInfo = 3\r\nserver.game.telemetry.enabled=true\r\n"
        );
        assert_eq!(
            read(&written),
            GrpcServerLines {
                port: PortLine::Valid(2943),
                ..COMPLETE
            }
        );
        assert_eq!(turn_on(&written), None);
        assert_eq!(turn_on(OWNER_FILE), None);
    }

    #[test]
    fn the_writer_uses_the_line_end_of_the_file() {
        assert_eq!(
            turn_on(b"g_language = english\ngrpc.client.server.port = x -- alt\n").unwrap(),
            b"g_language = english\ngrpc.client.server.port = 2942 -- alt\ngrpc.client.server.enabled=true\nserver.game.telemetry.enabled=true\n"
        );
        assert_eq!(
            turn_on(b"").unwrap(),
            b"grpc.client.server.enabled=true\r\ngrpc.client.server.port=2942\r\nserver.game.telemetry.enabled=true\r\n"
        );
    }

    #[test]
    fn the_writer_puts_a_value_into_an_empty_value_before_the_line_end() {
        assert_eq!(
            turn_on(b"grpc.client.server.port =\r\ngrpc.client.server.enabled = \r\nserver.game.telemetry.enabled=1\r\n").unwrap(),
            b"grpc.client.server.port =2942\r\ngrpc.client.server.enabled = true\r\nserver.game.telemetry.enabled=1\r\n"
        );
        assert_eq!(
            turn_on(b"grpc.client.server.port =\ngrpc.client.server.enabled = \nserver.game.telemetry.enabled=1").unwrap(),
            b"grpc.client.server.port =2942\ngrpc.client.server.enabled = true\nserver.game.telemetry.enabled=1"
        );
    }

    #[test]
    fn turning_off_changes_only_the_switches_that_are_on() {
        assert_eq!(
            turn_off(OWNER_FILE).unwrap(),
            b"\xEF\xBB\xBFg_language = english\r\n\r\ngrpc.client.server.enabled = false\r\ngrpc.client.server.port = 2942\r\nserver.game.telemetry.enabled = false\r\n"
        );

        // A quoted value with a comment after it, the last line of a key, a
        // line end of Linux, and a last line without a line end
        let file = b"grpc.client.server.enabled = true\ngrpc.client.server.enabled = \"1\" ; an\ngrpc.client.server.port = 2943 ; mein Port\nserver.game.telemetry.enabled=TRUE";
        let written = turn_off(file).unwrap();
        assert_eq!(
            written,
            b"grpc.client.server.enabled = true\ngrpc.client.server.enabled = false ; an\ngrpc.client.server.port = 2943 ; mein Port\nserver.game.telemetry.enabled=false"
        );
        assert_eq!(
            read(&written),
            GrpcServerLines {
                server_enabled: SwitchLine::Off,
                port: PortLine::Valid(2943),
                telemetry_enabled: SwitchLine::Off,
            }
        );
        assert_eq!(turn_off(&written), None);

        // A missing switch is off in the game: the program adds no line
        assert_eq!(
            turn_off(b"grpc.client.server.enabled = 1\r\n").unwrap(),
            b"grpc.client.server.enabled = false\r\n"
        );
        assert_eq!(turn_off(b"grpc.client.server.port = 2942\r\n"), None);
        assert_eq!(turn_off(b""), None);
    }

    #[test]
    fn does_not_change_a_file_that_it_cannot_read_safely() {
        let utf16 = |byte_order_mark: [u8; 2], to_bytes: fn(u16) -> [u8; 2]| -> Vec<u8> {
            byte_order_mark
                .into_iter()
                .chain(
                    "grpc.client.server.enabled=true\r\n"
                        .encode_utf16()
                        .flat_map(to_bytes),
                )
                .collect()
        };
        let little_endian = utf16([0xFF, 0xFE], u16::to_le_bytes);
        let big_endian = utf16([0xFE, 0xFF], u16::to_be_bytes);
        let without_byte_order_mark = little_endian[2..].to_vec();
        for file in [
            little_endian.as_slice(),
            big_endian.as_slice(),
            without_byte_order_mark.as_slice(),
            // A key of the server in the style of the console, and a key
            // without a value
            b"g_language = english\r\ngrpc.client.server.port 2943 ; = mein Port\r\n",
            b"Server.Game.Telemetry.Enabled\r\n",
        ] {
            assert!(
                UserConfigurationFile::parse(file).is_none(),
                "{}",
                String::from_utf8_lossy(file)
            );
        }
        // A different key in the style of the console
        assert_eq!(read(b"r_DisplayInfo 3\r\n").port, PortLine::Missing);

        let folder = TemporaryFolder::new("user-configuration");
        let environment = folder.create_folder("StarCitizen/LIVE");
        let path = environment.join("USER.cfg");
        fs::write(&path, &little_endian).unwrap();
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::NotReadable
        );
        assert!(!UserConfigurationState::NotReadable.is_telemetry_on());
        for is_on in [true, false] {
            assert_eq!(
                set_grpc_server(&environment, is_on, Local::now())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        assert_eq!(fs::read(&path).unwrap(), little_endian);
        assert!(backup_copies(&environment).is_empty());
    }

    #[test]
    fn each_change_makes_a_backup_copy_of_the_previous_file() {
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
            set_grpc_server(&environment, true, now).unwrap(),
            UserConfigurationChange::Written
        );
        assert_eq!(
            fs::read(environment.join("USER.cfg.2026-12-01_18-30-05-2.bak")).unwrap(),
            previous
        );
        assert_eq!(
            fs::read(environment.join("USER.cfg.2026-12-01_18-30-05.bak")).unwrap(),
            b"older"
        );
        let turned_on = GrpcServerLines {
            port: PortLine::Valid(2943),
            ..COMPLETE
        };
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Read(turned_on)
        );
        // No temporary file stays
        assert_eq!(fs::read_dir(&environment).unwrap().count(), 3);
        assert_eq!(
            set_grpc_server(&environment, true, now).unwrap(),
            UserConfigurationChange::NotNecessary
        );

        let turned_on_file = fs::read(environment.join("USER.cfg")).unwrap();
        assert_eq!(
            set_grpc_server(&environment, false, now).unwrap(),
            UserConfigurationChange::Written
        );
        assert_eq!(
            fs::read(environment.join("USER.cfg.2026-12-01_18-30-05-3.bak")).unwrap(),
            turned_on_file
        );
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Read(GrpcServerLines {
                server_enabled: SwitchLine::Off,
                telemetry_enabled: SwitchLine::Off,
                ..turned_on
            })
        );
        assert_eq!(backup_copies(&environment).len(), 3);
        assert_eq!(
            set_grpc_server(&environment, false, now).unwrap(),
            UserConfigurationChange::NotNecessary
        );
    }

    /// Each environment folder of the launcher, also one with a long name
    /// like TECH-PREVIEW, gets its row and can change
    #[test]
    fn checks_and_changes_each_environment_folder() {
        let folder = TemporaryFolder::new("user-configuration");
        for name in ["TECH-PREVIEW", "LIVE", "HOTFIX", "PTU", "EPTU"] {
            folder.write(&format!("StarCitizen/{name}/build_manifest.id"), "{}");
        }
        folder.write(
            "StarCitizen/TECH-PREVIEW/USER.cfg",
            "grpc.client.server.port = 2945\r\n",
        );
        let installation = folder.path("StarCitizen");

        let names: Vec<String> = check_environment_folders(&installation)
            .into_iter()
            .map(|environment| environment.name)
            .collect();
        assert_eq!(names, ["EPTU", "HOTFIX", "LIVE", "PTU", "TECH-PREVIEW"]);

        let tech_preview = installation.join("TECH-PREVIEW");
        assert_eq!(
            set_grpc_server(&tech_preview, true, Local::now()).unwrap(),
            UserConfigurationChange::Written
        );
        let environment = check_environment_folders(&installation)
            .into_iter()
            .find(|environment| environment.name == "TECH-PREVIEW")
            .unwrap();
        assert_eq!(environment.folder, tech_preview);
        assert_eq!(
            environment.state,
            UserConfigurationState::Read(GrpcServerLines {
                port: PortLine::Valid(2945),
                ..COMPLETE
            })
        );
        assert_eq!(backup_copies(&tech_preview).len(), 1);
    }

    #[test]
    fn only_turning_on_makes_a_missing_file_but_never_a_folder() {
        let folder = TemporaryFolder::new("user-configuration");
        let environment = folder.create_folder("StarCitizen/PTU");
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Missing
        );

        assert_eq!(
            set_grpc_server(&environment, false, Local::now()).unwrap(),
            UserConfigurationChange::NotNecessary
        );
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Missing
        );

        assert_eq!(
            set_grpc_server(&environment, true, Local::now()).unwrap(),
            UserConfigurationChange::Written
        );
        assert_eq!(
            read_user_configuration(&environment),
            UserConfigurationState::Read(COMPLETE)
        );
        assert!(backup_copies(&environment).is_empty());

        let missing_environment = folder.path("StarCitizen/EPTU");
        for is_on in [true, false] {
            assert!(set_grpc_server(&missing_environment, is_on, Local::now()).is_err());
        }
        assert!(!missing_environment.exists());
    }
}
