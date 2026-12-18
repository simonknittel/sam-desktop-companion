//! The tests of the critical rules, like `localAccessLayer.test.ts` of SAM

use std::fs;
use std::path::PathBuf;

use chrono::{DateTime, TimeDelta, Utc};

use super::storage::LoadProblem;
use super::{LocalAccessLayer, RelayUploadState};
use crate::log_file::RawMatch;
use crate::log_file::test_support::rules;
use crate::test_support::TemporaryFolder;

const CITIZEN_ID: &str = "clhaw95yi0000jr08ybuvy137";

/// One settings folder and one clock for all runs of the program
struct Computer {
    settings_folder: TemporaryFolder,
    now: DateTime<Utc>,
}

impl Computer {
    fn new() -> Self {
        Self {
            settings_folder: TemporaryFolder::new("local-access"),
            now: DateTime::parse_from_rfc3339("2026-11-23T18:00:00.000Z")
                .unwrap()
                .with_timezone(&Utc),
        }
    }

    fn advance(&mut self, seconds: i64) {
        self.now += TimeDelta::seconds(seconds);
    }

    fn file_path(&self) -> PathBuf {
        self.settings_folder
            .path(&format!("local_access_layer_{CITIZEN_ID}.json"))
    }

    fn load(&self) -> (LocalAccessLayer, Option<LoadProblem>) {
        LocalAccessLayer::load(self.settings_folder.root(), CITIZEN_ID, &rules()).unwrap()
    }

    /// A run of the program after the `welcome` of the relay
    fn start_program(&self) -> LocalAccessLayer {
        let (mut layer, problem) = self.load();
        assert!(problem.is_none());
        layer.start_reading(self.now);
        layer.set_relay_state(RelayUploadState::Accepting, self.now);
        layer
    }

    /// The rules read only the type and the time
    fn entry(&self, entry_type: &str) -> RawMatch {
        RawMatch {
            entry_type: entry_type.to_owned(),
            event_at: self.now,
            raw_line: String::new(),
            hash: String::new(),
            line_number: 1,
            game_environment: None,
            game_build: None,
        }
    }
}

#[test]
fn uploads_the_lines_of_a_type_that_turns_on_later_only_from_that_time_also_of_its_newer_versions()
{
    let mut computer = Computer::new();
    let mut layer = computer.start_program();
    assert!(!layer.announcement_summary().is_on);
    computer.advance(10);
    let line_before_turn_on = computer.entry("contractCompleteNotificationV2");
    computer.advance(10);

    layer
        .set_log_entry_types(&["contractCompleteNotification"], true, computer.now)
        .unwrap();
    computer.advance(10);
    let line_after_turn_on = computer.entry("contractCompleteNotificationV2");
    let line_of_type_that_is_off = computer.entry("ownDeath");

    assert!(!layer.goes_up_automatically(&line_before_turn_on));
    assert!(layer.goes_up_automatically(&line_after_turn_on));
    assert!(!layer.goes_up_automatically(&line_of_type_that_is_off));
    let summary = layer.announcement_summary();
    assert!(summary.is_on && summary.is_filtered);

    // A type that turns off stops also its waiting entries
    layer
        .set_log_entry_types(&["contractCompleteNotificationV2"], false, computer.now)
        .unwrap();
    assert!(!layer.goes_up_automatically(&line_after_turn_on));
}

#[test]
fn a_broken_file_gives_the_defaults_and_the_next_change_replaces_it() {
    let computer = Computer::new();
    assert!(LocalAccessLayer::load(computer.settings_folder.root(), "../other", &rules()).is_err());

    fs::write(
        computer.file_path(),
        "{\"version\": 1, \"log_entry_types\": [",
    )
    .unwrap();
    let (mut layer, problem) = computer.load();
    assert!(matches!(problem, Some(LoadProblem::InvalidJson(_))));
    assert!(!layer.announcement_summary().is_on);

    layer
        .set_log_entry_types(&["earnedNotificationV2"], true, computer.now)
        .unwrap();
    drop(layer);

    let stored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(computer.file_path()).unwrap()).unwrap();
    assert_eq!(stored["log_entry_types"][0]["type"], "earnedNotification");

    let (layer, problem) = computer.load();
    assert!(problem.is_none());
    assert!(layer.is_log_entry_type_on("earnedNotification"));
    assert!(layer.is_log_entry_type_on("earnedNotificationV2"));
    assert!(!layer.is_log_entry_type_on("joinPu"));
}

#[test]
fn reads_the_file_of_0_2_0_and_the_grpc_switch_keeps_its_value_after_a_restart() {
    let computer = Computer::new();
    // The file of version 0.2.0, which published programs write
    fs::write(
        computer.file_path(),
        r#"{"version":1,"log_entry_types":[{"type":"ownDeath","turned_on_at":"2026-11-23T17:00:00.000Z"}],"grpc_upload_turned_on_at":null}"#,
    )
    .unwrap();
    let mut layer = computer.start_program();
    assert!(layer.is_log_entry_type_on("ownDeath"));
    assert!(!layer.permits_grpc_upload());

    layer.set_grpc_upload(true, computer.now).unwrap();
    drop(layer);
    let mut layer = computer.start_program();
    assert!(layer.permits_grpc_upload());

    // The switch of the organization stops the frames
    layer.set_relay_state(RelayUploadState::Stopped, computer.now);
    assert!(!layer.permits_grpc_upload());

    layer.set_grpc_upload(false, computer.now).unwrap();
    drop(layer);
    assert!(!computer.start_program().permits_grpc_upload());
}

#[test]
fn the_switch_of_the_game_actions_is_off_by_default_and_keeps_its_value_after_a_restart() {
    let computer = Computer::new();
    // The file of version 0.2.0 has no switch of the game actions
    fs::write(
        computer.file_path(),
        r#"{"version":1,"log_entry_types":[],"grpc_upload_turned_on_at":"2026-11-23T17:00:00.000Z"}"#,
    )
    .unwrap();
    let mut layer = computer.start_program();
    assert!(!layer.are_game_actions_on());
    assert!(layer.is_grpc_upload_on());

    layer.set_game_actions(true, computer.now).unwrap();
    drop(layer);
    let mut layer = computer.start_program();
    assert!(layer.are_game_actions_on());
    // The other switch keeps its value
    assert!(layer.is_grpc_upload_on());
    let stored: serde_json::Value =
        serde_json::from_slice(&fs::read(computer.file_path()).unwrap()).unwrap();
    assert_eq!(
        stored["game_actions_turned_on_at"],
        serde_json::json!("2026-11-23T18:00:00.000Z")
    );

    layer.set_game_actions(false, computer.now).unwrap();
    drop(layer);
    assert!(!computer.start_program().are_game_actions_on());
}
