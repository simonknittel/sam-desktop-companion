//! The start with the operating system: a value in the run key of the user on
//! Windows, an XDG autostart file on Linux. Each SAM address has its own
//! entry, because each address has its own settings.

use std::io;

use companion_core::settings::SamAddress;

use crate::command_line::{AUTOSTART_ARGUMENT, ProgramCommand};

pub fn write(address: &SamAddress) -> io::Result<()> {
    let command = ProgramCommand::for_address(address)?.with_argument(AUTOSTART_ARGUMENT);
    platform::write(address, &command)
}

pub fn remove(address: &SamAddress) -> io::Result<()> {
    platform::remove(address)
}

#[cfg(any(target_os = "linux", test))]
fn desktop_entry(address: &SamAddress, command: &ProgramCommand) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={}\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        crate::command_line::display_name(address),
        command.desktop_entry_exec()
    )
}

#[cfg(windows)]
mod platform {
    use std::io;

    use companion_core::settings::SamAddress;
    use windows_registry::CURRENT_USER;

    use crate::command_line::{ProgramCommand, display_name};

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    pub fn write(address: &SamAddress, command: &ProgramCommand) -> io::Result<()> {
        CURRENT_USER
            .create(RUN_KEY)
            .and_then(|key| key.set_string(display_name(address), command.windows_command_line()))
            .map_err(io::Error::other)
    }

    pub fn remove(address: &SamAddress) -> io::Result<()> {
        let key = CURRENT_USER
            .options()
            .read()
            .write()
            .open(RUN_KEY)
            .map_err(io::Error::other)?;
        let name = display_name(address);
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
    use companion_core::settings::SamAddress;
    use directories::BaseDirs;

    use super::desktop_entry;
    use crate::APP_ID;
    use crate::command_line::{ProgramCommand, address_name};

    fn file_path(address: &SamAddress) -> io::Result<PathBuf> {
        let base_folders = BaseDirs::new()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no configuration folder"))?;
        let file_name = match address_name(address) {
            None => format!("{APP_ID}.desktop"),
            Some(address_name) => format!("{APP_ID}-{address_name}.desktop"),
        };
        Ok(base_folders.config_dir().join("autostart").join(file_name))
    }

    pub fn write(address: &SamAddress, command: &ProgramCommand) -> io::Result<()> {
        write_atomically(
            &file_path(address)?,
            desktop_entry(address, command).as_bytes(),
        )
    }

    pub fn remove(address: &SamAddress) -> io::Result<()> {
        match fs::remove_file(file_path(address)?) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::command_line::local_address;

    #[test]
    fn the_desktop_entry_starts_the_program_for_its_address() {
        let address = local_address();
        let command =
            ProgramCommand::new(&address, PathBuf::from("/home/name/sam-desktop-companion"))
                .with_argument(AUTOSTART_ARGUMENT);

        assert_eq!(
            desktop_entry(&address, &command),
            "[Desktop Entry]\nType=Application\nName=SAM Desktop Companion (http_localhost_3000)\nExec=/home/name/sam-desktop-companion --sam-base-url http://localhost:3000 --sam-auth-url http://localhost:5240 --sam-api-url http://localhost:5230 --autostart\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
        );
    }
}
