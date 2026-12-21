//! The game that the gRPC connector tries to reach. The gRPC interface tells
//! no game environment, no build and no version ("Game build" of
//! `docs/architecture/remote-control-program/grpc-interface.md` of SAM).
//! Thus, before each try, the connector takes the environment folder whose
//! `Game.log` changed last, because the game writes it while it runs, and
//! reads the build and the version from its `build_manifest.id`. The
//! connector reads only the time of `Game.log`, never its content
//! (principle 14 of the concept).

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

use super::user_configuration::read_port;
use crate::log_file::{
    BUILD_MANIFEST_FILE_NAME, HeaderField, LIVE_LOG_FILE_NAME, LogFileHeaderRule,
    list_environment_folders,
};
use crate::protocol::GameContext;
use crate::text_file::{read_small_file, strip_byte_order_mark};

/// Far above the size of a `build_manifest.id` (approximately 400 bytes)
const MAXIMUM_BUILD_MANIFEST_BYTES: u64 = 64 * 1024;

/// The game of a try of the connector
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedGame {
    /// The port of `USER.cfg` of the environment folder, else the default
    /// port
    pub address: SocketAddr,
    /// The game of the environment folder. Each value is None without an
    /// environment folder with `Game.log`, without the value, or for a value
    /// that its check refuses: the header rule of the log files for the
    /// environment and the build, the shared definitions for the version.
    pub context: GameContext,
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
    /// log entries, and the check of the version
    pub(crate) header_rule: LogFileHeaderRule,
}

impl GameFinder {
    /// The default address, without an environment, a build and a version
    pub(crate) fn default_game(&self) -> DetectedGame {
        DetectedGame {
            address: self.default_address,
            context: GameContext::default(),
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

        let port = read_port(&environment_folder);
        let accepts =
            |field: HeaderField, value: &str| self.header_rule.value_check(field).accepts(value);
        let manifest = read_build_manifest(&environment_folder);
        DetectedGame {
            address: SocketAddr::new(
                self.default_address.ip(),
                port.unwrap_or(self.default_address.port()),
            ),
            context: GameContext {
                game_environment: environment_folder
                    .file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| accepts(HeaderField::GameEnvironment, name))
                    .map(str::to_owned),
                game_build: manifest
                    .build
                    .filter(|build| accepts(HeaderField::GameBuild, build)),
                game_version: manifest
                    .version
                    .filter(|version| self.header_rule.game_version_check().accepts(version)),
            },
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

/// The values of `build_manifest.id` without their checks
#[derive(Default)]
struct BuildManifest {
    build: Option<String>,
    version: Option<String>,
}

/// `RequestedP4ChangeNum` (a text or a number) and `Version` (a text) in
/// `Data` of the JSON file
fn read_build_manifest(environment_folder: &Path) -> BuildManifest {
    let Ok(file) = read_small_file(
        &environment_folder.join(BUILD_MANIFEST_FILE_NAME),
        MAXIMUM_BUILD_MANIFEST_BYTES,
    ) else {
        return BuildManifest::default();
    };
    let Ok(manifest) = serde_json::from_slice::<Value>(strip_byte_order_mark(&file)) else {
        return BuildManifest::default();
    };
    let data = &manifest["Data"];
    BuildManifest {
        build: match &data["RequestedP4ChangeNum"] {
            Value::String(build) => Some(build.clone()),
            Value::Number(build) => Some(build.to_string()),
            _ => None,
        },
        version: data["Version"].as_str().map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddr};
    use std::path::Path;

    use super::{DetectedGame, GameFinder};
    use crate::log_file::LogFileHeaderRule;
    use crate::protocol::GameContext;
    use crate::test_support::TemporaryFolder;

    const DEFAULT_ADDRESS: SocketAddr =
        SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 2942);

    const VERSION: &str = "4.10.201.48085";

    fn finder(installation_folder: Option<&Path>) -> GameFinder {
        GameFinder {
            installation_folder: installation_folder.map(Path::to_path_buf),
            default_address: DEFAULT_ADDRESS,
            header_rule: LogFileHeaderRule::load().unwrap(),
        }
    }

    /// The structure of the file of the launcher, with CRLF
    fn build_manifest(build: &str, version: &str) -> String {
        format!(
            "{{\r\n    \"Data\": {{\r\n        \"Branch\": \"sc-alpha-4.10.0\",\r\n        \"RequestedP4ChangeNum\": \"{build}\",\r\n        \"Version\": \"{version}\"\r\n    }}\r\n}}"
        )
    }

    fn game(
        port: u16,
        environment: Option<&str>,
        build: Option<&str>,
        version: Option<&str>,
    ) -> DetectedGame {
        DetectedGame {
            address: SocketAddr::new(DEFAULT_ADDRESS.ip(), port),
            context: GameContext {
                game_environment: environment.map(str::to_owned),
                game_build: build.map(str::to_owned),
                game_version: version.map(str::to_owned),
            },
        }
    }

    /// Each case has one environment folder with `Game.log`. The runtime
    /// tests select the folder with the newest `Game.log`.
    #[test]
    fn reads_the_port_the_build_and_the_version_of_each_form_of_the_files() {
        for (name, user_configuration, manifest, expected) in [
            (
                "PTU",
                "\u{feff}grpc.client.server.port=2944\r\n",
                format!("\u{feff}{}", build_manifest("13248297", VERSION)),
                game(2944, Some("PTU"), Some("13248297"), Some(VERSION)),
            ),
            // A `USER.cfg` without a port, the build as a number, and no
            // version
            (
                "LIVE",
                "g_language = english\r\n",
                "{\"Data\": {\"RequestedP4ChangeNum\": 13220821}}".to_owned(),
                game(2942, Some("LIVE"), Some("13220821"), None),
            ),
            (
                "LIVE",
                "grpc.client.server.port = 2943",
                "not JSON".to_owned(),
                game(2943, Some("LIVE"), None, None),
            ),
            // A name, a build and a version that the checks refuse
            (
                "Live Copy",
                "grpc.client.server.port = 2943",
                build_manifest("13220821 hotfix", "4.10.201-hotfix"),
                game(2943, None, None, None),
            ),
        ] {
            let folder = TemporaryFolder::new("game-detection");
            folder.write(&format!("StarCitizen/{name}/Game.log"), "Log started\r\n");
            folder.write(&format!("StarCitizen/{name}/USER.cfg"), user_configuration);
            folder.write(&format!("StarCitizen/{name}/build_manifest.id"), manifest);
            assert_eq!(
                finder(Some(&folder.path("StarCitizen"))).find(),
                expected,
                "{name}"
            );
        }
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
            build_manifest("13220821", VERSION),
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
}
