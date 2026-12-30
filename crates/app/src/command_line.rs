//! The command line of the program: the arguments of this start, and the
//! command lines and the names of the entries of the operating system (the
//! autostart, the URL scheme and the notifications) and of the start after
//! an update. A portable program can move, thus the program writes its
//! entries again at each start.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use companion_core::settings::{SamAddress, SamUrls};

use crate::PROGRAM_NAME;

/// The start with the operating system. After the onboarding and while the
/// run in the tray is on, the program then opens no window.
pub const AUTOSTART_ARGUMENT: &str = "--autostart";

/// Replace the URLs of the build and of the environment, in the sequence of
/// [`SamUrls`]. The entries of the autostart and of the URL scheme have them for
/// an address that is not the address of the build, because the registry of
/// Windows cannot set an environment variable.
const URL_ARGUMENTS: [&str; 3] = ["--sam-base-url", "--sam-auth-url", "--sam-api-url"];

/// The start of the new version after an update: the window tells the new
/// version
pub const UPDATED_ARGUMENT: &str = "--updated";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arguments {
    pub is_autostart: bool,
    pub sam_urls: SamUrls,
    pub is_updated: bool,
}

impl Arguments {
    /// Ignores unknown arguments. The parse stops at the first argument
    /// without `--` (the URL of a link, see `url_scheme`) and at an argument
    /// that is not valid Unicode. The entries of the operating system put the
    /// URL last, and on Windows a URL with a quote adds arguments after it.
    pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Self {
        let mut parsed = Self::default();
        let mut arguments = arguments.into_iter().skip(1);
        while let Some(argument) = arguments.next() {
            match argument.to_str() {
                Some(AUTOSTART_ARGUMENT) => parsed.is_autostart = true,
                Some(UPDATED_ARGUMENT) => parsed.is_updated = true,
                Some(value) if value.starts_with("--") => {
                    if let Some(index) = URL_ARGUMENTS.iter().position(|name| *name == value) {
                        parsed.sam_urls[index] =
                            arguments.next().and_then(|value| value.into_string().ok());
                    }
                }
                _ => break,
            }
        }
        parsed
    }
}

/// The name of the settings folder of the SAM address. None for the address
/// of the build.
pub fn address_name(address: &SamAddress) -> Option<&str> {
    let build_address = SamAddress::of_build().ok().flatten();
    (build_address.as_ref() != Some(address)).then(|| address.folder_name())
}

/// The name of the program, with the address when it is not the address of
/// the build
pub fn display_name(address: &SamAddress) -> String {
    match address_name(address) {
        None => PROGRAM_NAME.to_owned(),
        Some(address_name) => format!("{PROGRAM_NAME} ({address_name})"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramCommand {
    program: PathBuf,
    arguments: Vec<String>,
}

impl ProgramCommand {
    /// The program file of this start. An address that is not the address of
    /// the build goes into the arguments, because the run key of Windows
    /// cannot set an environment variable.
    pub fn for_address(address: &SamAddress) -> io::Result<Self> {
        Ok(Self::new(address, current_program_path()?))
    }

    pub fn new(address: &SamAddress, program: PathBuf) -> Self {
        let arguments = match address_name(address) {
            None => Vec::new(),
            Some(_) => URL_ARGUMENTS
                .into_iter()
                .zip(address.urls())
                .flat_map(|(name, url)| [name.to_owned(), url.to_owned()])
                .collect(),
        };
        Self { program, arguments }
    }

    pub fn with_argument(mut self, argument: &str) -> Self {
        self.arguments.push(argument.to_owned());
        self
    }

    /// Starts the program. The new process runs on after the end of this
    /// process.
    pub fn spawn(&self) -> io::Result<()> {
        Command::new(&self.program)
            .args(&self.arguments)
            .stdin(Stdio::null())
            .spawn()
            .map(drop)
    }

    #[cfg(windows)]
    pub fn program_path(&self) -> &std::path::Path {
        &self.program
    }

    /// The command line for the registry. Only the program path gets
    /// quotes: a path on Windows cannot contain a quote. The arguments
    /// contain no space and no quote: the SAM address is a parsed URL with
    /// only a scheme, a host and a port.
    #[cfg(any(windows, test))]
    pub fn windows_command_line(&self) -> String {
        let mut command_line = format!("\"{}\"", self.program.display());
        for argument in &self.arguments {
            command_line.push(' ');
            command_line.push_str(argument);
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
    if let Some(app_image) = app_image_path() {
        return Ok(app_image);
    }
    std::env::current_exe()
}

/// The program file in the AppImage (`scripts/linux-release/build-in-container.sh`)
#[cfg(target_os = "linux")]
const APP_IMAGE_PROGRAM_PATH: &str = "usr/bin/sam-desktop-companion";

/// The AppImage file of a program in an AppImage. The runtime of the
/// AppImage sets `APPIMAGE` and `APPDIR`. Only a regular file, not a
/// symbolic link, because an update replaces the file.
#[cfg(target_os = "linux")]
fn app_image_path() -> Option<PathBuf> {
    let app_image = PathBuf::from(std::env::var_os("APPIMAGE")?);
    // The runtime can give a path with a symbolic link (for example in
    // TMPDIR), but `current_exe` gives the real path
    let app_folder = std::fs::canonicalize(std::env::var_os("APPDIR")?).ok()?;
    let program = std::env::current_exe().ok()?;
    let is_regular_file =
        std::fs::symlink_metadata(&app_image).is_ok_and(|metadata| metadata.file_type().is_file());
    (is_regular_file && is_program_of_app_image(&app_image, &app_folder, &program))
        .then_some(app_image)
}

/// A program that a different AppImage starts (for example from the
/// terminal of an AppImage) gets `APPIMAGE` and `APPDIR` of that AppImage.
/// Only the program file of the AppImage layout in `APPDIR` is the program
/// of `APPIMAGE`. Else the entries and an update would use the file of a
/// different program.
#[cfg(target_os = "linux")]
fn is_program_of_app_image(
    app_image: &std::path::Path,
    app_folder: &std::path::Path,
    program: &std::path::Path,
) -> bool {
    app_image.is_absolute()
        && app_folder.is_absolute()
        && program == app_folder.join(APP_IMAGE_PROGRAM_PATH)
}

/// The file that an update replaces. On Linux only an AppImage: else the
/// owner downloads the new version by hand.
pub fn replaceable_program_path() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        app_image_path()
    }
    #[cfg(windows)]
    {
        std::env::current_exe().ok()
    }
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

/// The local stack of SAM
#[cfg(test)]
pub(crate) fn local_address() -> SamAddress {
    SamAddress::parse("http://localhost:3000")
        .and_then(|address| address.with_services("http://localhost:5240", "http://localhost:5230"))
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Linux paths are not absolute on Windows
    #[cfg(target_os = "linux")]
    #[test]
    fn only_a_program_in_the_folder_of_the_app_image_uses_the_app_image_file() {
        let app_image = PathBuf::from("/home/name/Programs/sam-desktop-companion-x86_64.AppImage");
        let app_folder = PathBuf::from("/tmp/.mount_sam-deABC123");

        assert!(is_program_of_app_image(
            &app_image,
            &app_folder,
            &app_folder.join("usr/bin/sam-desktop-companion"),
        ));
        // A program that a different AppImage started
        assert!(!is_program_of_app_image(
            &app_image,
            &app_folder,
            &PathBuf::from("/home/name/sam-desktop-companion"),
        ));
        assert!(!is_program_of_app_image(
            &app_image,
            &app_folder,
            &app_folder.join("usr/bin/other-program"),
        ));
        assert!(!is_program_of_app_image(
            &app_image,
            &PathBuf::from("/"),
            &PathBuf::from("/home/name/sam-desktop-companion"),
        ));
        assert!(!is_program_of_app_image(
            &app_image,
            &PathBuf::from("/tmp/.mount_sam"),
            &PathBuf::from("/tmp/.mount_sam-deABC123/usr/bin/sam-desktop-companion"),
        ));
        assert!(!is_program_of_app_image(
            &PathBuf::from("relative.AppImage"),
            &app_folder,
            &app_folder.join("usr/bin/sam-desktop-companion"),
        ));
    }

    #[test]
    fn ignores_the_arguments_after_the_url() {
        let arguments = Arguments::parse(
            [
                "sam-desktop-companion.exe",
                "--sam-base-url",
                "http://localhost:3000",
                UPDATED_ARGUMENT,
                "--sam-auth-url",
                "http://localhost:5240",
                "sam-desktop-companion://open",
                "--sam-api-url",
                "https://other.example.com",
                AUTOSTART_ARGUMENT,
            ]
            .map(OsString::from),
        );

        assert_eq!(
            arguments,
            Arguments {
                is_autostart: false,
                sam_urls: [
                    Some("http://localhost:3000".to_owned()),
                    Some("http://localhost:5240".to_owned()),
                    None,
                ],
                is_updated: true,
            }
        );
    }

    #[test]
    fn the_exec_value_escapes_the_reserved_characters() {
        let address = local_address();
        let command = ProgramCommand::new(
            &address,
            PathBuf::from("/home/name/Programs/SAM $Companion/sam-desktop-companion"),
        )
        .with_argument("100%");

        assert_eq!(
            command.desktop_entry_exec(),
            "\"/home/name/Programs/SAM \\\\$Companion/sam-desktop-companion\" --sam-base-url http://localhost:3000 --sam-auth-url http://localhost:5240 --sam-api-url http://localhost:5230 100%%"
        );
        assert_eq!(address_name(&address), Some("http_localhost_3000"));
    }
}
