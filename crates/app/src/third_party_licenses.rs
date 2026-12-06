//! The notices of the third-party licenses: `THIRD-PARTY-LICENSES.html` in
//! the root of the repository (`scripts/update-third-party-licenses.sh` makes
//! it). The program contains the file, and the link "Lizenzen" of the tab
//! "Einstellungen" opens it in the default browser.

use std::io;
use std::path::{Path, PathBuf};

use companion_core::atomic_file::write_atomically;

const NOTICES: &[u8] = include_bytes!("../../../THIRD-PARTY-LICENSES.html");

/// The name of the file in the settings folder, like the file of a release
const FILE_NAME: &str = "THIRD-PARTY-LICENSES.html";

/// Writes the notices into the settings folder and opens them in the default
/// browser. It blocks the thread, thus call it outside of the UI thread.
///
/// The error of the browser start can contain the path of the file. Thus
/// write only the kind of the error into the log.
pub fn open_in_browser(settings_folder: &Path) -> io::Result<()> {
    let path = write_notices(settings_folder)?;
    open::that_detached(path)
}

/// Each call writes the file again, thus the file agrees with the version of
/// the program
fn write_notices(settings_folder: &Path) -> io::Result<PathBuf> {
    let path = settings_folder.join(FILE_NAME);
    write_atomically(&path, NOTICES)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notices_contain_the_licenses_of_the_font_and_of_gpui() {
        let notices = std::str::from_utf8(NOTICES).unwrap();
        for text in [
            // The embedded font Roboto Mono
            "SIL OPEN FONT LICENSE Version 1.1",
            // GPUI
            "https://crates.io/crates/gpui-pre/",
            "Zed Industries",
            // GPUI Kit and its icons
            "https://crates.io/crates/gpui-kit/",
            "Longbridge",
            "Lucide Icons and Contributors",
        ] {
            assert!(notices.contains(text), "the notices do not contain {text}");
        }
    }

    #[test]
    fn writes_the_notices_into_the_settings_folder() {
        let settings_folder = std::env::temp_dir().join(format!(
            "sam-desktop-companion-third-party-licenses-{}",
            std::process::id()
        ));

        let path = write_notices(&settings_folder).unwrap();
        let written = std::fs::read(&path);
        let _ = std::fs::remove_dir_all(&settings_folder);

        assert_eq!(path, settings_folder.join(FILE_NAME));
        assert_eq!(written.unwrap(), NOTICES);
    }
}
