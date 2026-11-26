//! The command line that starts the program from an entry of the operating
//! system: the autostart and the URL scheme. A portable program can move,
//! thus the program writes its entries again at each start.

use std::io;
use std::path::PathBuf;

use companion_core::settings::{DEFAULT_BASE_URL, SamAddress};

use crate::PROGRAM_NAME;
use crate::arguments::BASE_URL_ARGUMENT;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramCommand {
    program: PathBuf,
    arguments: Vec<String>,
    /// The name of the settings folder of the SAM address. None for the
    /// address of the build.
    address_name: Option<String>,
}

impl ProgramCommand {
    /// The program file of this start. An address that is not the address of
    /// the build goes into the arguments, because the run key of Windows
    /// cannot set an environment variable.
    pub fn for_address(address: &SamAddress) -> io::Result<Self> {
        Ok(Self::new(address, current_program_path()?))
    }

    pub fn new(address: &SamAddress, program: PathBuf) -> Self {
        let build_address = DEFAULT_BASE_URL.and_then(|text| SamAddress::parse(text).ok());
        if build_address.as_ref() == Some(address) {
            return Self {
                program,
                arguments: Vec::new(),
                address_name: None,
            };
        }
        Self {
            program,
            arguments: vec![BASE_URL_ARGUMENT.to_owned(), address.issuer().to_owned()],
            address_name: Some(address.folder_name().to_owned()),
        }
    }

    pub fn with_argument(mut self, argument: &str) -> Self {
        self.arguments.push(argument.to_owned());
        self
    }

    #[cfg(any(target_os = "linux", test))]
    pub fn address_name(&self) -> Option<&str> {
        self.address_name.as_deref()
    }

    /// The name of the program, with the address when it is not the address
    /// of the build
    pub fn display_name(&self) -> String {
        match &self.address_name {
            None => PROGRAM_NAME.to_owned(),
            Some(address_name) => format!("{PROGRAM_NAME} ({address_name})"),
        }
    }

    #[cfg(windows)]
    pub fn program_path(&self) -> &std::path::Path {
        &self.program
    }

    /// The command line for the registry, with the quotes of
    /// `CommandLineToArgvW`
    #[cfg(any(windows, test))]
    pub fn windows_command_line(&self) -> String {
        // A path on Windows cannot contain a quote, and the first argument
        // has no escape sequences
        let mut command_line = format!("\"{}\"", self.program.display());
        for argument in &self.arguments {
            command_line.push(' ');
            command_line.push_str(&quote_windows_argument(argument));
        }
        command_line
    }

    /// The `Exec` value of the desktop entry specification
    #[cfg(any(target_os = "linux", test))]
    pub fn desktop_entry_exec(&self) -> String {
        let program = self.program.to_string_lossy();
        std::iter::once(program.as_ref())
            .chain(self.arguments.iter().map(String::as_str))
            .map(quote_exec_argument)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// The AppImage mounts the program in a temporary folder at each start, thus
/// an entry must start the AppImage file
fn current_program_path() -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(app_image) = std::env::var_os("APPIMAGE") {
        return Ok(PathBuf::from(app_image));
    }
    std::env::current_exe()
}

#[cfg(any(windows, test))]
fn quote_windows_argument(argument: &str) -> String {
    let needs_quotes = argument.is_empty()
        || argument
            .chars()
            .any(|character| matches!(character, ' ' | '\t' | '\n' | '"'));
    if !needs_quotes {
        return argument.to_owned();
    }

    let mut quoted = String::from("\"");
    let mut backslash_count = 0;
    for character in argument.chars() {
        match character {
            '\\' => backslash_count += 1,
            '"' => {
                // The backslashes before a quote and the quote get a backslash
                quoted.push_str(&"\\".repeat(backslash_count * 2 + 1));
                quoted.push('"');
                backslash_count = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslash_count));
                quoted.push(character);
                backslash_count = 0;
            }
        }
    }
    // The closing quote must not get a backslash
    quoted.push_str(&"\\".repeat(backslash_count * 2));
    quoted.push('"');
    quoted
}

/// The quotes of `Exec`, then the escape of a string value: a literal
/// backslash in quotes becomes four backslashes
#[cfg(any(target_os = "linux", test))]
fn quote_exec_argument(argument: &str) -> String {
    const RESERVED_CHARACTERS: &str = " \t\n\"'\\><~|&;$*?#()`";

    let needs_quotes = argument.is_empty()
        || argument
            .chars()
            .any(|character| RESERVED_CHARACTERS.contains(character));
    let quoted = if needs_quotes {
        let mut quoted = String::from("\"");
        for character in argument.chars() {
            if matches!(character, '"' | '`' | '$' | '\\') {
                quoted.push('\\');
            }
            quoted.push(character);
        }
        quoted.push('"');
        quoted
    } else {
        argument.to_owned()
    };

    quoted
        .replace('%', "%%")
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_windows_command_line_quotes_the_program_and_each_argument_with_spaces() {
        let address = SamAddress::parse("http://localhost:3000").unwrap();
        let command = ProgramCommand::new(
            &address,
            PathBuf::from(r"C:\Users\Name With Space\sam-desktop-companion.exe"),
        )
        .with_argument(r#"with space\"#)
        .with_argument(r#"a"b"#);

        assert_eq!(
            command.windows_command_line(),
            r#""C:\Users\Name With Space\sam-desktop-companion.exe" --sam-base-url http://localhost:3000 "with space\\" "a\"b""#
        );
    }

    #[test]
    fn the_exec_value_escapes_the_reserved_characters() {
        let address = SamAddress::parse("http://localhost:3000").unwrap();
        let command = ProgramCommand::new(
            &address,
            PathBuf::from("/home/name/Programs/SAM $Companion/sam-desktop-companion"),
        )
        .with_argument("100%");

        assert_eq!(
            command.desktop_entry_exec(),
            "\"/home/name/Programs/SAM \\\\$Companion/sam-desktop-companion\" --sam-base-url http://localhost:3000 100%%"
        );
        assert_eq!(command.address_name(), Some("http_localhost_3000"));
    }
}
