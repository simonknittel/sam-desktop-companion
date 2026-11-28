//! The command line of the program

use std::ffi::OsString;

/// The start with the operating system. After the onboarding and while the
/// run in the tray is on, the program then opens no window.
pub const AUTOSTART_ARGUMENT: &str = "--autostart";

/// Replaces the SAM address of the build and of `SAM_BASE_URL`. The entries
/// of the autostart and of the URL scheme have it for an address that is not
/// the address of the build, because the registry of Windows cannot set an
/// environment variable.
pub const BASE_URL_ARGUMENT: &str = "--sam-base-url";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Arguments {
    pub is_autostart: bool,
    pub base_url: Option<String>,
    /// The first argument without `--`: the URL of a link (see
    /// `url_scheme`). Do not write it into a log: a website gives it.
    pub url: Option<String>,
}

impl Arguments {
    /// Ignores unknown arguments and arguments that are not valid Unicode.
    /// The parse stops at the URL: the entries of the operating system put
    /// it last, and on Windows a URL with a quote adds arguments after it.
    pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Self {
        let mut parsed = Self::default();
        let mut arguments = arguments.into_iter().skip(1);
        while let Some(argument) = arguments.next() {
            match argument.to_str() {
                Some(AUTOSTART_ARGUMENT) => parsed.is_autostart = true,
                Some(BASE_URL_ARGUMENT) => {
                    parsed.base_url = arguments.next().and_then(|value| value.into_string().ok());
                }
                Some(value) if value.starts_with("--") => {}
                url => {
                    parsed.url = url.map(str::to_owned);
                    break;
                }
            }
        }
        parsed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_the_arguments_after_the_url() {
        let arguments = Arguments::parse(
            [
                "sam-desktop-companion.exe",
                BASE_URL_ARGUMENT,
                "http://localhost:3000",
                "sam-desktop-companion://open",
                BASE_URL_ARGUMENT,
                "https://other.example.com",
                AUTOSTART_ARGUMENT,
            ]
            .map(OsString::from),
        );

        assert_eq!(
            arguments,
            Arguments {
                is_autostart: false,
                base_url: Some("http://localhost:3000".to_owned()),
                url: Some("sam-desktop-companion://open".to_owned()),
            }
        );
    }
}
