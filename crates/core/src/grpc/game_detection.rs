//! The game that the gRPC connector tries to reach. The gRPC interface tells
//! no game environment and no build ("Game build" of
//! `docs/remote-control-program/grpc-interface.md` of SAM). Thus, before each
//! try, the connector takes the environment folder whose `Game.log` changed
//! last, because the game writes it while it runs. The connector reads only
//! the time of `Game.log`, never its content (principle 14 of the concept).

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::user_configuration::{UserConfigurationState, read_user_configuration};
use crate::log_file::{
    BUILD_MANIFEST_FILE_NAME, HeaderField, LIVE_LOG_FILE_NAME, LogFileHeaderRule,
    list_environment_folders,
};
use crate::text_file::{read_small_file, split_byte_order_mark};

/// Far above the size of a `build_manifest.id` (approximately 400 bytes)
const MAXIMUM_BUILD_MANIFEST_BYTES: u64 = 64 * 1024;

/// The game of a try of the connector
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedGame {
    /// The port of `USER.cfg` of the environment folder, else the default
    /// port
    pub address: SocketAddr,
    /// The name of the environment folder, for example `LIVE`. None without
    /// an environment folder with `Game.log`, or for a name that the header
    /// rule of the log files refuses.
    pub game_environment: Option<String>,
    /// `RequestedP4ChangeNum` of `build_manifest.id` of the environment
    /// folder, for example `13220821`. None without the value, or for a
    /// number that the header rule of the log files refuses.
    pub game_build: Option<String>,
    /// The environment folder whose `Game.log` changed last. None without an
    /// environment folder with `Game.log`. It contains the name of the user:
    /// do not write it into a log.
    pub environment_folder: Option<PathBuf>,
}

/// Finds the game before each try of the connector
#[derive(Clone, Debug)]
pub(crate) struct GameFinder {
    /// None: each try uses the default address
    pub(crate) installation_folder: Option<PathBuf>,
    /// The address when `USER.cfg` has no valid port:
    /// `DEFAULT_GAME_GRPC_ADDRESS`. A valid port of `USER.cfg` replaces its
    /// port.
    pub(crate) default_address: SocketAddr,
    /// The check of the environment and of the build, the same as for the
    /// log entries
    pub(crate) header_rule: LogFileHeaderRule,
}

impl GameFinder {
    /// The default address, without an environment and a build
    pub(crate) fn default_game(&self) -> DetectedGame {
        DetectedGame {
            address: self.default_address,
            game_environment: None,
            game_build: None,
            environment_folder: None,
        }
    }

    /// It reads the file system: run it outside of the async tasks
    pub(crate) fn find(&self) -> DetectedGame {
        let Some(environment_folder) = self
            .installation_folder
            .as_deref()
            .and_then(newest_environment_folder)
        else {
            return self.default_game();
        };

        let port = match read_user_configuration(&environment_folder) {
            UserConfigurationState::Read(lines) => lines.port(),
            UserConfigurationState::Missing | UserConfigurationState::NotReadable => None,
        };
        let accepts =
            |field: HeaderField, value: &str| self.header_rule.value_check(field).accepts(value);
        DetectedGame {
            address: SocketAddr::new(
                self.default_address.ip(),
                port.unwrap_or(self.default_address.port()),
            ),
            game_environment: environment_folder
                .file_name()
                .and_then(|name| name.to_str())
                .filter(|name| accepts(HeaderField::GameEnvironment, name))
                .map(str::to_owned),
            game_build: read_build(&environment_folder)
                .filter(|build| accepts(HeaderField::GameBuild, build)),
            environment_folder: Some(environment_folder),
        }
    }
}

/// The environment folder whose `Game.log` changed last. None when no
/// environment folder has a `Game.log`.
fn newest_environment_folder(installation_folder: &Path) -> Option<PathBuf> {
    list_environment_folders(installation_folder)
        .ok()?
        .into_iter()
        .filter_map(|folder| Some((game_log_modified(&folder)?, folder)))
        .max_by(|first, second| first.0.cmp(&second.0))
        .map(|(_, folder)| folder)
}

fn game_log_modified(environment_folder: &Path) -> Option<SystemTime> {
    let metadata = fs::metadata(environment_folder.join(LIVE_LOG_FILE_NAME)).ok()?;
    if !metadata.is_file() {
        return None;
    }
    metadata.modified().ok()
}

/// `RequestedP4ChangeNum` in `Data` of the JSON file, as a text or a number
fn read_build(environment_folder: &Path) -> Option<String> {
    let file = read_small_file(
        &environment_folder.join(BUILD_MANIFEST_FILE_NAME),
        MAXIMUM_BUILD_MANIFEST_BYTES,
    )
    .ok()?;
    let (_, json) = split_byte_order_mark(&file);
    let manifest: Value = serde_json::from_slice(json).ok()?;
    match &manifest["Data"]["RequestedP4ChangeNum"] {
        Value::String(build) => Some(build.clone()),
        Value::Number(build) => Some(build.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::net::{Ipv4Addr, SocketAddr};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime};

    use super::{DetectedGame, GameFinder};
    use crate::log_file::LogFileHeaderRule;
    use crate::test_support::TemporaryFolder;

    const DEFAULT_ADDRESS: SocketAddr =
        SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 2942);

    fn finder(installation_folder: Option<&Path>) -> GameFinder {
        GameFinder {
            installation_folder: installation_folder.map(Path::to_path_buf),
            default_address: DEFAULT_ADDRESS,
            header_rule: LogFileHeaderRule::load().unwrap(),
        }
    }

    /// The structure of the file of the launcher, with CRLF
    fn build_manifest(build: &str) -> String {
        format!(
            "{{\r\n    \"Data\": {{\r\n        \"Branch\": \"sc-alpha-4.10.0\",\r\n        \"RequestedP4ChangeNum\": \"{build}\",\r\n        \"Version\": \"4.10.201.48085\"\r\n    }}\r\n}}"
        )
    }

    /// An environment folder whose `Game.log` changed the given seconds ago
    fn write_environment(
        folder: &TemporaryFolder,
        name: &str,
        seconds_ago: u64,
        user_configuration: Option<&str>,
        build_manifest: &str,
    ) {
        let environment = format!("StarCitizen/{name}");
        let game_log = folder.write(&format!("{environment}/Game.log"), "Log started\r\n");
        File::options()
            .write(true)
            .open(game_log)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(seconds_ago))
            .unwrap();
        folder.write(&format!("{environment}/build_manifest.id"), build_manifest);
        if let Some(user_configuration) = user_configuration {
            folder.write(&format!("{environment}/USER.cfg"), user_configuration);
        }
    }

    fn game(
        port: u16,
        environment: Option<&str>,
        build: Option<&str>,
        environment_folder: Option<PathBuf>,
    ) -> DetectedGame {
        DetectedGame {
            address: SocketAddr::new(DEFAULT_ADDRESS.ip(), port),
            game_environment: environment.map(str::to_owned),
            game_build: build.map(str::to_owned),
            environment_folder,
        }
    }

    #[test]
    fn takes_the_environment_folder_with_the_newest_game_log() {
        let folder = TemporaryFolder::new("game-detection");
        write_environment(
            &folder,
            "LIVE",
            600,
            Some("grpc.client.server.port = 2943\r\n"),
            &build_manifest("13220821"),
        );
        write_environment(
            &folder,
            "PTU",
            60,
            Some("\u{feff}grpc.client.server.port=2944\r\n"),
            &format!("\u{feff}{}", build_manifest("13248297")),
        );
        // An environment before the first start of the game
        folder.write(
            "StarCitizen/EPTU/build_manifest.id",
            build_manifest("13300000"),
        );

        let installation = folder.path("StarCitizen");
        assert_eq!(
            finder(Some(&installation)).find(),
            game(
                2944,
                Some("PTU"),
                Some("13248297"),
                Some(installation.join("PTU"))
            )
        );

        // A `USER.cfg` without a port, and the build as a number
        write_environment(
            &folder,
            "LIVE",
            0,
            Some("g_language = english\r\n"),
            "{\"Data\": {\"RequestedP4ChangeNum\": 13220821}}",
        );
        assert_eq!(
            finder(Some(&installation)).find(),
            game(
                2942,
                Some("LIVE"),
                Some("13220821"),
                Some(installation.join("LIVE"))
            )
        );
    }

    /// The launcher also installs environments with longer names, for
    /// example TECH-PREVIEW. The header rule accepts a hyphen.
    #[test]
    fn takes_an_environment_folder_with_a_long_name() {
        let folder = TemporaryFolder::new("game-detection");
        write_environment(
            &folder,
            "LIVE",
            600,
            Some("grpc.client.server.port = 2943\r\n"),
            &build_manifest("13220821"),
        );
        write_environment(
            &folder,
            "TECH-PREVIEW",
            60,
            Some("grpc.client.server.port = 2945\r\n"),
            &build_manifest("13300001"),
        );

        let installation = folder.path("StarCitizen");
        assert_eq!(
            finder(Some(&installation)).find(),
            game(
                2945,
                Some("TECH-PREVIEW"),
                Some("13300001"),
                Some(installation.join("TECH-PREVIEW"))
            )
        );
    }

    #[test]
    fn without_an_environment_folder_the_game_has_the_default_port() {
        let folder = TemporaryFolder::new("game-detection");
        assert_eq!(finder(None).find(), game(2942, None, None, None));
        assert_eq!(
            finder(Some(&folder.path("StarCitizen"))).find(),
            game(2942, None, None, None)
        );

        // No environment folder has a `Game.log`
        folder.write(
            "StarCitizen/LIVE/build_manifest.id",
            build_manifest("13220821"),
        );
        folder.write(
            "StarCitizen/LIVE/USER.cfg",
            "grpc.client.server.port = 2943",
        );
        assert_eq!(
            finder(Some(&folder.path("StarCitizen"))).find(),
            game(2942, None, None, None)
        );
    }

    #[test]
    fn a_name_or_a_build_that_the_header_rule_refuses_stays_empty() {
        let folder = TemporaryFolder::new("game-detection");
        write_environment(
            &folder,
            "Live Copy",
            0,
            Some("grpc.client.server.port = 2943"),
            &build_manifest("13220821 hotfix"),
        );
        // The folder stays, for the row of the environment folder
        let environment_folder = Some(folder.path("StarCitizen/Live Copy"));
        assert_eq!(
            finder(Some(&folder.path("StarCitizen"))).find(),
            game(2943, None, None, environment_folder.clone())
        );

        write_environment(&folder, "Live Copy", 0, None, "not JSON");
        assert_eq!(
            finder(Some(&folder.path("StarCitizen"))).find(),
            game(2943, None, None, environment_folder)
        );
    }
}
