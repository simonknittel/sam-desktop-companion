//! `USER.cfg` of an environment folder: the port of the gRPC interface of
//! the game (decision 39 of the concept of SAM). The program only reads the
//! file (decision 60): the owner turns on Game Telemetry in the settings of
//! the game.
//!
//! The rules of the file:
//!
//! - A setting is a line `key=value`. Spaces around `=` are allowed. The
//!   letter case of a key has no effect.
//! - A line that starts with `;`, `--`, `//` or `#` is a comment. One of
//!   these markers after a space starts a comment at the end of a line, for
//!   example `grpc.client.server.port = 2943 ; my port`.
//! - The last line of a key wins.
//!
//! The program does not take a port from a file that it cannot read safely:
//! a file in UTF-16 (a byte order mark of UTF-16, or a NUL byte), and a file
//! with the key of the port in a line without `=`, for example
//! `grpc.client.server.port 2943` in the style of the console of the game.

use std::io;
use std::path::Path;

use crate::text_file::{read_small_file, split_byte_order_mark};

const USER_CONFIGURATION_FILE_NAME: &str = "USER.cfg";

/// The port of the gRPC interface when `USER.cfg` has no valid port
pub(crate) const DEFAULT_GAME_GRPC_PORT: u16 = 2942;

const SERVER_PORT_KEY: &str = "grpc.client.server.port";

/// The game accepts only the ports from 1024 to 65535
/// (`grpc.client.server.port` of the official documentation)
const MINIMUM_PORT: u16 = 1024;

const COMMENT_PREFIXES: [&[u8]; 4] = [b";", b"--", b"//", b"#"];

/// Little endian and big endian. The program reads only UTF-8.
const UTF16_BYTE_ORDER_MARKS: [&[u8]; 2] = [b"\xFF\xFE", b"\xFE\xFF"];

/// Far above the size of a normal `USER.cfg`, so that a broken file cannot
/// fill the memory
const MAXIMUM_FILE_BYTES: u64 = 1024 * 1024;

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

/// A setting line: the key, and the value without the spaces around it and
/// without a comment at the end
struct Setting<'line> {
    key: &'line [u8],
    /// None for a line without `=`. Then the key is the first word of the
    /// line, for example in `grpc.client.server.port 2943`.
    value: Option<&'line [u8]>,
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
    Some(Setting {
        key: content[..equals_sign].trim_ascii(),
        value: Some(content[equals_sign + 1..].trim_ascii()),
    })
}

fn unquoted(value: &[u8]) -> &[u8] {
    value
        .strip_prefix(b"\"")
        .and_then(|inner| inner.strip_suffix(b"\""))
        .unwrap_or(value)
}

/// None for a value that is not a number from 1024 to 65535
fn to_port(value: &[u8]) -> Option<u16> {
    std::str::from_utf8(unquoted(value))
        .ok()?
        .parse::<u16>()
        .ok()
        .filter(|&port| port >= MINIMUM_PORT)
}

/// The value of the last line of the port. The outer None is for a file that
/// the program cannot read safely (see the rules of the module).
fn port_value(file: &[u8]) -> Option<Option<&[u8]>> {
    if UTF16_BYTE_ORDER_MARKS
        .iter()
        .any(|byte_order_mark| file.starts_with(byte_order_mark))
        || file.contains(&0)
    {
        return None;
    }
    let (_, text) = split_byte_order_mark(file);
    let mut port_value = None;
    // `\r\n` gives a `\r` at the end of the line, which the parse removes
    for line in text.split(|&byte| byte == b'\n') {
        let Some(setting) = parse_setting(line) else {
            continue;
        };
        if setting.key.eq_ignore_ascii_case(SERVER_PORT_KEY.as_bytes()) {
            port_value = Some(setting.value?);
        }
    }
    Some(port_value)
}

/// The valid port of the file. None for a missing file, a file without a
/// valid port, a file that cannot be read, and a file larger than 1 MiB. It
/// reads the file system: run it outside of the async tasks.
pub(super) fn read_port(environment_folder: &Path) -> Option<u16> {
    match read_small_file(
        &environment_folder.join(USER_CONFIGURATION_FILE_NAME),
        MAXIMUM_FILE_BYTES,
    ) {
        Ok(file) => port_value(&file)?.and_then(to_port),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{port_value, read_port, to_port};
    use crate::test_support::TemporaryFolder;

    /// Like the file of the owner, with the byte order mark of an editor
    const OWNER_FILE: &[u8] = b"\xEF\xBB\xBFg_language = english\r\n\r\ngrpc.client.server.enabled = true\r\ngrpc.client.server.port = 2943\r\nserver.game.telemetry.enabled = true\r\n";

    fn port(file: &[u8]) -> Option<u16> {
        port_value(file).expect("a readable file").and_then(to_port)
    }

    #[test]
    fn reads_the_port_of_the_last_line() {
        assert_eq!(port(OWNER_FILE), Some(2943));
        // Comments, other spaces, the letter case of the key, quotes, the
        // last line of a key, and a comment at the end of a line
        let file = b"-- grpc.client.server.port = 2940\r\n\
            GRPC.Client.Server.Port\t=\t2941\n\
            grpc.client.server.port = \"2944\"  ; mein Port\n\
            // grpc.client.server.port = 2945\n\
            # grpc.client.server.port = 2946";
        assert_eq!(port(file), Some(2944));
        assert_eq!(port(b""), None);
        assert_eq!(port(b"grpc.client.server.port = 0"), None);
        assert_eq!(port(b"grpc.client.server.port = 1023"), None);
        assert_eq!(port(b"grpc.client.server.port = 1024"), Some(1024));
        assert_eq!(port(b"grpc.client.server.port = 65536"), None);
        assert_eq!(port(b"grpc.client.server.port ="), None);
        // A different key in the style of the console
        assert_eq!(
            port(b"r_DisplayInfo 3\r\ngrpc.client.server.port=2947"),
            Some(2947)
        );
    }

    #[test]
    fn takes_no_port_of_a_file_that_it_cannot_read_safely() {
        let little_endian: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(
                "grpc.client.server.port=2943\r\n"
                    .encode_utf16()
                    .flat_map(u16::to_le_bytes),
            )
            .collect();
        let without_byte_order_mark = little_endian[2..].to_vec();
        for file in [
            little_endian.as_slice(),
            without_byte_order_mark.as_slice(),
            b"g_language = english\r\ngrpc.client.server.port 2943 ; = mein Port\r\n",
        ] {
            assert_eq!(
                port_value(file).flatten(),
                None,
                "{}",
                String::from_utf8_lossy(file)
            );
        }
    }

    #[test]
    fn reads_the_file_of_the_environment_folder() {
        let folder = TemporaryFolder::new("user-configuration");
        let environment = folder.create_folder("StarCitizen/PTU");
        assert_eq!(read_port(&environment), None);

        folder.write("StarCitizen/PTU/USER.cfg", OWNER_FILE);
        assert_eq!(read_port(&environment), Some(2943));
    }
}
