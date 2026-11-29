//! The tests of the critical rules, like `localAccessLayer.test.ts` of SAM

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, TimeDelta, Utc};

use super::storage::LoadProblem;
use super::{LocalAccessLayer, RelayUploadState};
use crate::log_file::RawMatch;
use crate::log_file::test_support::rules;
use crate::protocol::StateCapabilityId;

const CITIZEN_ID: &str = "clhaw95yi0000jr08ybuvy137";

static FOLDER_NUMBER: AtomicUsize = AtomicUsize::new(0);

/// One settings folder and one clock for all runs of the program
struct Computer {
    settings_folder: PathBuf,
    now: DateTime<Utc>,
}

impl Computer {
    fn new() -> Self {
        let settings_folder = std::env::temp_dir().join(format!(
            "companion-core-local-access-{}-{}",
            std::process::id(),
            FOLDER_NUMBER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&settings_folder).unwrap();
        Self {
            settings_folder,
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
            .join(format!("local_access_layer_{CITIZEN_ID}.json"))
    }

    fn load(&self) -> (LocalAccessLayer, Option<LoadProblem>) {
        LocalAccessLayer::load(&self.settings_folder, CITIZEN_ID, &rules()).unwrap()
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

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.settings_folder);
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
    assert!(LocalAccessLayer::load(&computer.settings_folder, "../other", &rules()).is_err());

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
fn the_state_capabilities_are_off_by_default_and_keep_their_rule_after_a_restart() {
    let computer = Computer::new();
    // The file of a program without the states
    fs::write(
        computer.file_path(),
        "{\"version\": 1, \"log_entry_types\": [{\"type\": \"ownDeath\", \"turned_on_at\": \"2026-11-23T17:00:00.000Z\"}]}",
    )
    .unwrap();
    let mut layer = computer.start_program();
    assert!(layer.is_log_entry_type_on("ownDeath"));
    for capability_id in StateCapabilityId::ALL {
        assert!(!layer.permits_state_upload(*capability_id));
    }

    layer
        .set_state_capability(StateCapabilityId::PlayerVitals, true)
        .unwrap();
    drop(layer);

    let mut layer = computer.start_program();
    assert!(layer.permits_state_upload(StateCapabilityId::PlayerVitals));
    assert!(!layer.permits_state_upload(StateCapabilityId::WalletBalance));
    assert!(layer.is_log_entry_type_on("ownDeath"));

    // The switch of the organization stops the values
    layer.set_relay_state(RelayUploadState::Stopped, computer.now);
    assert!(!layer.permits_state_upload(StateCapabilityId::PlayerVitals));
}
