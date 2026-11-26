//! The start with the operating system: a value in the run key of the user on
//! Windows, an XDG autostart file on Linux. Each SAM address has its own
//! entry, because each address has its own settings.

use std::io;
use std::path::{Path, PathBuf};

use companion_core::settings::{DEFAULT_BASE_URL, SamAddress};

use crate::PROGRAM_NAME;
use crate::arguments::{AUTOSTART_ARGUMENT, BASE_URL_ARGUMENT};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutostartEntry {
    /// None for the SAM address of the build
    address_name: Option<String>,
    program: PathBuf,
    arguments: Vec<String>,
}

impl AutostartEntry {
    /// The entry for the program file of this start. A portable program can
    /// move, thus the program writes the entry again at each start.
    pub fn for_address(address: &SamAddress) -> io::Result<Self> {
        Ok(Self::new(address, current_program_path()?))
    }

    fn new(address: &SamAddress, program: PathBuf) -> Self {
        let build_address = DEFAULT_BASE_URL.and_then(|text| SamAddress::parse(text).ok());
        let mut arguments = vec![AUTOSTART_ARGUMENT.to_owned()];
        let address_name = if build_address.as_ref() == Some(address) {
            None
        } else {
            arguments.push(BASE_URL_ARGUMENT.to_owned());
            arguments.push(address.issuer().to_owned());
            Some(address.folder_name().to_owned())
        };
        Self {
            address_name,
            program,
            arguments,
        }
    }

    fn display_name(&self) -> String {
        match &self.address_name {
            None => PROGRAM_NAME.to_owned(),
            Some(address_name) => format!("{PROGRAM_NAME} ({address_name})"),
        }
    }

    pub fn write(&self) -> io::Result<()> {
        platform::write(self)
    }

    pub fn remove(&self) -> io::Result<()> {
        platform::remove(self)
    }
}

/// The AppImage mounts the program in a temporary folder at each start, thus
/// the entry must start the AppImage file
fn current_program_path() -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(app_image) = std::env::var_os("APPIMAGE") {
        return Ok(PathBuf::from(app_image));
    }
    std::env::current_exe()
}

/// The command line for the run key, with the quotes of `CommandLineToArgvW`
#[cfg(any(windows, test))]
fn windows_command_line(program: &Path, arguments: &[String]) -> String {
    // A path on Windows cannot contain a quote, and the first argument has no
    // escape sequences
    let mut command_line = format!("\"{}\"", program.display());
    for argument in arguments {
        command_line.push(' ');
        command_line.push_str(&quote_windows_argument(argument));
    }
    command_line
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

/// The `Exec` value of the desktop entry specification
#[cfg(any(target_os = "linux", test))]
fn desktop_entry_exec(program: &Path, arguments: &[String]) -> String {
    let program = program.to_string_lossy();
    std::iter::once(program.as_ref())
        .chain(arguments.iter().map(String::as_str))
        .map(quote_exec_argument)
        .collect::<Vec<_>>()
        .join(" ")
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

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(entry: &AutostartEntry) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        entry.display_name(),
        desktop_entry_exec(&entry.program, &entry.arguments)
    )
}

#[cfg(windows)]
mod platform {
    use std::io;

    use windows_registry::CURRENT_USER;

    use super::{AutostartEntry, windows_command_line};

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn write(entry: &AutostartEntry) -> io::Result<()> {
        CURRENT_USER
            .create(RUN_KEY)
            .and_then(|key| {
                key.set_string(
                    entry.display_name(),
                    windows_command_line(&entry.program, &entry.arguments),
                )
            })
            .map_err(io::Error::other)
    }

    pub fn remove(entry: &AutostartEntry) -> io::Result<()> {
        let key = CURRENT_USER
            .options()
            .read()
            .write()
            .open(RUN_KEY)
            .map_err(io::Error::other)?;
        let name = entry.display_name();
        if key.get_type(&name).is_err() {
            return Ok(());
        }
        key.remove_value(&name).map_err(io::Error::other)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;
    use std::io;
    use std::path::PathBuf;

    use directories::BaseDirs;

    use super::{AutostartEntry, desktop_entry};

    const FILE_STEM: &str = "sam-desktop-companion";

    fn file_path(entry: &AutostartEntry) -> io::Result<PathBuf> {
        let base_folders = BaseDirs::new()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no configuration folder"))?;
        let file_name = match &entry.address_name {
            None => format!("{FILE_STEM}.desktop"),
            Some(address_name) => format!("{FILE_STEM}-{address_name}.desktop"),
        };
        Ok(base_folders.config_dir().join("autostart").join(file_name))
    }

    pub fn write(entry: &AutostartEntry) -> io::Result<()> {
        let path = file_path(entry)?;
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        // The session reads the file at the next login: a rename never shows
        // a part of the file
        let temporary_path = path.with_extension("desktop.tmp");
        fs::write(&temporary_path, desktop_entry(entry))?;
        fs::rename(&temporary_path, &path)
    }

    pub fn remove(entry: &AutostartEntry) -> io::Result<()> {
        match fs::remove_file(file_path(entry)?) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use std::io;

    use super::AutostartEntry;

    pub fn write(_entry: &AutostartEntry) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn remove(_entry: &AutostartEntry) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_run_key_quotes_the_program_and_each_argument_with_spaces() {
        let arguments = [
            AUTOSTART_ARGUMENT.to_owned(),
            r#"with space\"#.to_owned(),
            r#"a"b"#.to_owned(),
        ];

        assert_eq!(
            windows_command_line(
                Path::new(r"C:\Users\Name With Space\sam-desktop-companion.exe"),
                &arguments
            ),
            r#""C:\Users\Name With Space\sam-desktop-companion.exe" --autostart "with space\\" "a\"b""#
        );
    }

    #[test]
    fn the_desktop_entry_starts_the_program_for_its_address() {
        let address = SamAddress::parse("http://localhost:3000").unwrap();
        let entry = AutostartEntry::new(
            &address,
            PathBuf::from("/home/name/Programs/SAM $Companion/sam-desktop-companion"),
        );

        assert_eq!(
            desktop_entry(&entry),
            "[Desktop Entry]\nType=Application\nName=SAM Desktop Companion (http_localhost_3000)\nExec=\"/home/name/Programs/SAM \\\\$Companion/sam-desktop-companion\" --autostart --sam-base-url http://localhost:3000\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
        );
    }
}
