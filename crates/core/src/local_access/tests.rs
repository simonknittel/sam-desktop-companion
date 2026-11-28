//! The tests of the critical rules, like `localAccessLayer.test.ts` of SAM

use std::fs;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};

use super::{LoadProblem, LocalAccessEntry, LocalAccessLayer, RelayUploadState};
use crate::log_file::LogFileRules;

const CITIZEN_ID: &str = "clhaw95yi0000jr08ybuvy137";

static RULES: LazyLock<LogFileRules> = LazyLock::new(|| LogFileRules::load().unwrap());
static FOLDER_NUMBER: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
struct TestEntry {
    entry_type: &'static str,
    iso_date: String,
    key: String,
}

impl LocalAccessEntry for TestEntry {
    fn entry_type(&self) -> &str {
        self.entry_type
    }

    fn iso_date(&self) -> &str {
        &self.iso_date
    }

    fn key(&self) -> &str {
        &self.key
    }
}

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
        LocalAccessLayer::load(&self.settings_folder, CITIZEN_ID, &RULES).unwrap()
    }

    /// A run of the program after the `welcome` of the relay
    fn start_program(&self) -> LocalAccessLayer {
        let (mut layer, problem) = self.load();
        assert!(problem.is_none());
        layer.start_reading(self.now);
        layer.set_relay_state(RelayUploadState::Accepting, self.now);
        layer
    }

    fn entry(&self, entry_type: &'static str) -> TestEntry {
        let iso_date = self.now.to_rfc3339_opts(SecondsFormat::Millis, true);
        TestEntry {
            entry_type,
            key: format!("{entry_type} {iso_date}"),
            iso_date,
        }
    }
}

impl Drop for Computer {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.settings_folder);
    }
}

#[test]
fn only_the_entries_from_the_start_of_the_reading_go_up() {
    let mut computer = Computer::new();
    let line_before_start = computer.entry("joinPu");
    computer.advance(60);

    let mut layer = computer.start_program();
    layer
        .set_log_entry_types(&["joinPu"], true, computer.now)
        .unwrap();
    computer.advance(5);
    let line_after_start = computer.entry("joinPu");
    assert_eq!(
        layer.select_automatic_uploads([&line_before_start, &line_after_start]),
        [&line_after_start]
    );

    // Before the `welcome` of a new connection, the entries wait in the
    // queue of the runtime
    layer.set_relay_state(RelayUploadState::Unknown, computer.now);
    assert_eq!(
        layer.select_automatic_uploads([&line_after_start]),
        [&line_after_start]
    );

    // A restart of the program, also a short one, reads live from its time
    drop(layer);
    computer.advance(5);
    let line_while_not_running = computer.entry("joinPu");
    computer.advance(5);
    let mut second_run = computer.start_program();
    computer.advance(5);
    let line_of_second_run = computer.entry("joinPu");
    assert_eq!(
        second_run.select_automatic_uploads([
            &line_before_start,
            &line_while_not_running,
            &line_of_second_run
        ]),
        [&line_of_second_run]
    );

    // A different installation folder restarts the reading
    second_run.stop_reading();
    assert!(
        second_run
            .select_automatic_uploads([&line_of_second_run])
            .is_empty()
    );
    computer.advance(5);
    second_run.start_reading(computer.now);
    assert_eq!(second_run.reads_live_since(), Some(computer.now));
    assert!(
        second_run
            .select_automatic_uploads([&line_of_second_run])
            .is_empty()
    );
}

#[test]
fn after_a_switch_only_the_lines_read_live_from_its_end_go_up() {
    let mut computer = Computer::new();
    let mut layer = computer.start_program();
    layer
        .set_log_entry_types(&["joinPu"], true, computer.now)
        .unwrap();
    computer.advance(5);
    let live_line = computer.entry("joinPu");

    // The live line did not go up before the switch, for example because the
    // relay was not available
    layer.set_relay_state(RelayUploadState::Stopped, computer.now);
    computer.advance(5);
    let stopped_line = computer.entry("joinPu");
    assert!(layer.select_automatic_uploads([&live_line]).is_empty());

    computer.advance(5);
    layer.set_relay_state(RelayUploadState::Accepting, computer.now);
    computer.advance(5);
    let line_after_switch = computer.entry("joinPu");
    assert_eq!(
        layer.select_automatic_uploads([&live_line, &stopped_line, &line_after_switch]),
        [&line_after_switch]
    );

    // Like the switch: a connection that ended
    layer.set_relay_state(RelayUploadState::Ended, computer.now);
    computer.advance(5);
    let line_without_connection = computer.entry("joinPu");
    assert!(
        layer
            .select_automatic_uploads([&line_after_switch])
            .is_empty()
    );
    computer.advance(5);
    layer.set_relay_state(RelayUploadState::Accepting, computer.now);
    assert!(
        layer
            .select_automatic_uploads([&line_after_switch, &line_without_connection])
            .is_empty()
    );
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

    assert_eq!(
        layer.select_automatic_uploads([
            &line_before_turn_on,
            &line_after_turn_on,
            &line_of_type_that_is_off
        ]),
        [&line_after_turn_on]
    );
    let summary = layer.announcement_summary();
    assert!(summary.is_on && summary.is_filtered);

    // A type that turns off stops also its waiting entries
    layer
        .set_log_entry_types(&["contractCompleteNotificationV2"], false, computer.now)
        .unwrap();
    assert!(
        layer
            .select_automatic_uploads([&line_after_turn_on])
            .is_empty()
    );
}

#[test]
fn a_broken_file_gives_the_defaults_and_the_next_change_replaces_it() {
    let computer = Computer::new();
    assert!(LocalAccessLayer::load(&computer.settings_folder, "../other", &RULES).is_err());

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

/// A file of an earlier version has the stored live periods
#[test]
fn loads_a_file_with_live_periods_and_leaves_them_out_at_the_next_write() {
    let computer = Computer::new();
    fs::write(
        computer.file_path(),
        r#"{"version":1,"log_entry_types":[{"type":"joinPu","turned_on_at":"2026-11-23T17:00:00.000Z"}],"live_periods":{"periods":[{"started_at":"2026-11-23T17:00:00.000Z","ended_at":"2026-11-23T17:30:00.000Z"}],"can_continue_last_period":true}}"#,
    )
    .unwrap();

    let (mut layer, problem) = computer.load();
    assert!(problem.is_none());
    assert!(layer.is_log_entry_type_on("joinPu"));

    layer
        .set_log_entry_types(&["ownDeath"], true, computer.now)
        .unwrap();
    let stored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(computer.file_path()).unwrap()).unwrap();
    assert!(stored.get("live_periods").is_none());
    assert_eq!(stored["log_entry_types"].as_array().map(Vec::len), Some(2));
}
