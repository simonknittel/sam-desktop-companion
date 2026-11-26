//! The start with the operating system: a value in the run key of the user on
//! Windows, an XDG autostart file on Linux. Each SAM address has its own
//! entry, because each address has its own settings.

use std::io;

use companion_core::settings::SamAddress;

use crate::arguments::AUTOSTART_ARGUMENT;
use crate::command_line::ProgramCommand;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AutostartEntry {
    command: ProgramCommand,
}

impl AutostartEntry {
    pub fn for_address(address: &SamAddress) -> io::Result<Self> {
        Ok(Self::new(ProgramCommand::for_address(address)?))
    }

    fn new(command: ProgramCommand) -> Self {
        Self {
            command: command.with_argument(AUTOSTART_ARGUMENT),
        }
    }

    pub fn write(&self) -> io::Result<()> {
        platform::write(self)
    }

    pub fn remove(&self) -> io::Result<()> {
        platform::remove(self)
    }
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(entry: &AutostartEntry) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        entry.command.display_name(),
        entry.command.desktop_entry_exec()
    )
}

#[cfg(windows)]
mod platform {
    use std::io;

    use windows_registry::CURRENT_USER;

    use super::AutostartEntry;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn write(entry: &AutostartEntry) -> io::Result<()> {
        CURRENT_USER
            .create(RUN_KEY)
            .and_then(|key| {
                key.set_string(
                    entry.command.display_name(),
                    entry.command.windows_command_line(),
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
        let name = entry.command.display_name();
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

    use companion_core::atomic_file::write_atomically;
    use directories::BaseDirs;

    use super::{AutostartEntry, desktop_entry};

    const FILE_STEM: &str = "sam-desktop-companion";

    fn file_path(entry: &AutostartEntry) -> io::Result<PathBuf> {
        let base_folders = BaseDirs::new()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no configuration folder"))?;
        let file_name = match entry.command.address_name() {
            None => format!("{FILE_STEM}.desktop"),
            Some(address_name) => format!("{FILE_STEM}-{address_name}.desktop"),
        };
        Ok(base_folders.config_dir().join("autostart").join(file_name))
    }

    pub fn write(entry: &AutostartEntry) -> io::Result<()> {
        write_atomically(&file_path(entry)?, desktop_entry(entry).as_bytes())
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
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn the_desktop_entry_starts_the_program_for_its_address() {
        let address = SamAddress::parse("http://localhost:3000").unwrap();
        let entry = AutostartEntry::new(ProgramCommand::new(
            &address,
            PathBuf::from("/home/name/sam-desktop-companion"),
        ));

        assert_eq!(
            desktop_entry(&entry),
            "[Desktop Entry]\nType=Application\nName=SAM Desktop Companion (http_localhost_3000)\nExec=/home/name/sam-desktop-companion --sam-base-url http://localhost:3000 --autostart\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
        );
    }
}
