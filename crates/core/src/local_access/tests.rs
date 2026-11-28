//! The tests of the critical rules, like `localAccessLayer.test.ts` of SAM

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};

use super::{LoadProblem, LocalAccessEntry, LocalAccessLayer, ReadingEnd, RelayUploadState};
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
        layer.start_reading(self.now).unwrap();
        layer
            .set_relay_state(RelayUploadState::Accepting, self.now)
            .unwrap();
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
fn after_a_switch_only_the_lines_read_live_from_its_end_go_up() {
    let mut computer = Computer::new();
    let older_line = computer.entry("joinPu");
    computer.advance(60);

    let mut layer = computer.start_program();
    layer
        .set_log_entry_types(&["joinPu"], true, computer.now)
        .unwrap();
    computer.advance(5);
    let live_line = computer.entry("joinPu");
    computer.advance(5);
    layer.heartbeat(computer.now).unwrap();
    assert_eq!(
        layer.select_automatic_uploads([&older_line, &live_line], computer.now),
        [&live_line]
    );

    // The live line did not go up before the switch, for example because the
    // relay was not available
    layer
        .set_relay_state(RelayUploadState::Stopped, computer.now)
        .unwrap();
    computer.advance(5);
    let stopped_line = computer.entry("joinPu");
    assert!(
        layer
            .select_automatic_uploads([&live_line], computer.now)
            .is_empty()
    );

    computer.advance(5);
    layer
        .set_relay_state(RelayUploadState::Accepting, computer.now)
        .unwrap();
    computer.advance(5);
    let line_after_start = computer.entry("joinPu");

    assert_eq!(
        layer.select_automatic_uploads(
            [&older_line, &live_line, &stopped_line, &line_after_start],
            computer.now
        ),
        [&line_after_start]
    );
}

#[test]
fn a_restart_after_a_crash_uploads_the_lines_of_the_gap_only_within_30_seconds() {
    for (gap_seconds, is_uploaded) in [(20, true), (60, false)] {
        let mut computer = Computer::new();
        let mut first_run = computer.start_program();
        first_run
            .set_log_entry_types(&["joinPu"], true, computer.now)
            .unwrap();
        computer.advance(10);
        first_run.heartbeat(computer.now).unwrap();

        // The program crashes: the period ends at its last heartbeat
        drop(first_run);
        computer.advance(5);
        let line_of_gap = computer.entry("joinPu");
        computer.advance(gap_seconds - 5);

        let second_run = computer.start_program();
        let uploads = second_run.select_automatic_uploads([&line_of_gap], computer.now);
        assert_eq!(uploads.len(), usize::from(is_uploaded), "{gap_seconds} s");
    }
}

#[test]
fn only_a_quit_lets_a_restart_continue_the_period() {
    for (reading_end, is_uploaded) in [(ReadingEnd::Quit, true), (ReadingEnd::Stop, false)] {
        let mut computer = Computer::new();
        let mut first_run = computer.start_program();
        first_run
            .set_log_entry_types(&["joinPu"], true, computer.now)
            .unwrap();
        computer.advance(10);
        first_run.stop_reading(reading_end, computer.now).unwrap();
        drop(first_run);

        computer.advance(5);
        let line_of_gap = computer.entry("joinPu");
        computer.advance(5);

        let second_run = computer.start_program();
        let uploads = second_run.select_automatic_uploads([&line_of_gap], computer.now);
        assert_eq!(uploads.len(), usize::from(is_uploaded), "{reading_end:?}");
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

    assert_eq!(
        layer.select_automatic_uploads(
            [
                &line_before_turn_on,
                &line_after_turn_on,
                &line_of_type_that_is_off
            ],
            computer.now
        ),
        [&line_after_turn_on]
    );
    let summary = layer.announcement_summary();
    assert!(summary.is_on && summary.is_filtered);
}

#[test]
fn after_a_restart_offers_the_entries_of_the_stored_periods_that_the_relay_does_not_have() {
    let mut computer = Computer::new();
    let first_run_start = computer.now;
    let mut first_run = computer.start_program();
    first_run
        .set_log_entry_types(&["joinPu"], true, computer.now)
        .unwrap();
    computer.advance(5);
    let line_that_the_relay_has = computer.entry("joinPu");
    computer.advance(1);
    let line_that_did_not_go_up = computer.entry("joinPu");
    computer.advance(4);
    first_run.heartbeat(computer.now).unwrap();
    drop(first_run);

    // No continuation: the lines of the gap stay on the computer
    computer.advance(600);
    let line_of_gap = computer.entry("joinPu");
    computer.advance(10);
    let mut second_run = computer.start_program();

    let relay_keys = HashSet::from([line_that_the_relay_has.key.clone()]);
    let stored_lines = [
        &line_that_the_relay_has,
        &line_that_did_not_go_up,
        &line_of_gap,
    ];
    assert_eq!(
        second_run.select_first_uploads(stored_lines, &relay_keys, computer.now),
        [&line_that_did_not_go_up]
    );
    // The read of the runtime starts at the first stored period
    assert_eq!(
        second_run.oldest_live_period_start(computer.now),
        Some(first_run_start)
    );

    // A different installation folder
    second_run.remove_live_periods().unwrap();
    assert!(
        second_run
            .select_first_uploads(stored_lines, &relay_keys, computer.now)
            .is_empty()
    );
    assert_eq!(second_run.oldest_live_period_start(computer.now), None);

    drop(second_run);

    // A period older than the retention time is not stored any more
    let mut third_run = computer.start_program();
    third_run
        .stop_reading(ReadingEnd::Stop, computer.now)
        .unwrap();
    computer.advance(8 * 24 * 60 * 60);
    assert_eq!(third_run.oldest_live_period_start(computer.now), None);
}

#[test]
fn a_broken_file_gives_the_defaults_and_the_next_change_replaces_it() {
    let mut computer = Computer::new();
    assert!(LocalAccessLayer::load(&computer.settings_folder, "../other", &RULES).is_err());

    fs::write(
        computer.file_path(),
        "{\"version\": 1, \"log_entry_types\": [",
    )
    .unwrap();
    let (mut layer, problem) = computer.load();
    assert!(matches!(problem, Some(LoadProblem::InvalidJson(_))));
    assert!(!layer.announcement_summary().is_on);

    layer.start_reading(computer.now).unwrap();
    layer
        .set_relay_state(RelayUploadState::Accepting, computer.now)
        .unwrap();
    layer
        .set_log_entry_types(&["earnedNotificationV2"], true, computer.now)
        .unwrap();
    computer.advance(10);
    layer.heartbeat(computer.now).unwrap();
    drop(layer);

    let stored: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(computer.file_path()).unwrap()).unwrap();
    assert_eq!(stored["log_entry_types"][0]["type"], "earnedNotification");
    assert_eq!(
        stored["live_periods"]["periods"][0]["ended_at"],
        "2026-11-23T18:00:10.000Z"
    );
    assert_eq!(stored["live_periods"]["can_continue_last_period"], true);

    let (layer, problem) = computer.load();
    assert!(problem.is_none());
    assert!(layer.is_log_entry_type_on("earnedNotification"));
    assert!(layer.is_log_entry_type_on("earnedNotificationV2"));
    assert!(!layer.is_log_entry_type_on("joinPu"));
}
