//! The tests with the shared test data of SAM (see `shared/fixtures/README.md`).
//! The Rust connector must give the same results as the TypeScript connector.

use std::path::Path;

use chrono::NaiveDateTime;
use serde::Deserialize;

use super::file_system::FileSystemLogFile;
use super::log_entry_hash::create_log_entry_hash;
use super::reader::LogFileReader;
use super::selection::session_start_from_file_name;
use super::test_support::{rules, shared_path};

#[derive(Deserialize)]
struct ExpectedMatchesFile {
    files: Vec<ExpectedFile>,
}

#[derive(Deserialize)]
struct ExpectedFile {
    path: String,
    session_start_from_file_name: Option<String>,
    game_environment: Option<String>,
    game_build: Option<String>,
    matches: Vec<ExpectedMatch>,
}

#[derive(Deserialize)]
struct ExpectedMatch {
    line_number: u64,
    #[serde(rename = "type")]
    entry_type: String,
    iso_date: String,
    raw_line: String,
    raw_line_with_marker: String,
    hash: String,
}

#[derive(Deserialize)]
struct IpAddressCasesFile {
    cases: Vec<IpAddressCase>,
}

#[derive(Deserialize)]
struct IpAddressCase {
    description: String,
    input: String,
    output: String,
    input_contains_ip_address: bool,
    output_contains_ip_address: bool,
}

#[derive(Deserialize)]
struct HashCasesFile {
    cases: Vec<HashCase>,
}

#[derive(Deserialize)]
struct HashCase {
    description: String,
    #[serde(rename = "type")]
    entry_type: String,
    oldest_type: String,
    raw_line_with_marker: String,
    hash: String,
}

fn read_json<Value: for<'json> Deserialize<'json>>(relative_path: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(shared_path(relative_path)).unwrap()).unwrap()
}

fn expected_files() -> Vec<ExpectedFile> {
    read_json::<ExpectedMatchesFile>("fixtures/log-files/expected-matches.json").files
}

/// The fields of a match, in the order of the sort of `expected-matches.json`,
/// and the values of the header
type MatchFields = (
    u64,
    String,
    String,
    String,
    String,
    Option<String>,
    Option<String>,
);

#[test]
fn loads_and_compiles_all_shared_patterns() {
    let definitions: serde_json::Value = read_json("definitions/log-entry-patterns.json");
    let pattern_count = definitions["patterns"].as_array().unwrap().len();

    assert!(pattern_count > 0);
    assert_eq!(rules().patterns.len(), pattern_count);
}

#[test]
fn gives_the_expected_matches_of_the_shared_log_files() {
    let expected_files = expected_files();
    assert!(!expected_files.is_empty());

    for expected_file in expected_files {
        let path = shared_path("fixtures/log-files").join(&expected_file.path);
        let environment_folder = path.parent().unwrap().to_owned();
        let file = FileSystemLogFile::from_path(path, environment_folder).unwrap();
        let result = LogFileReader::new(rules()).read(&[file], || false);
        assert!(result.failed_files.is_empty());

        let mut found: Vec<MatchFields> = result
            .matches
            .into_iter()
            .map(|found| {
                (
                    found.line_number,
                    found.entry_type,
                    found.iso_date,
                    found.raw_line,
                    found.hash,
                    found.game_environment,
                    found.game_build,
                )
            })
            .collect();
        found.sort();
        let mut expected: Vec<MatchFields> = expected_file
            .matches
            .into_iter()
            .map(|expected| {
                (
                    expected.line_number,
                    expected.entry_type,
                    expected.iso_date,
                    expected.raw_line_with_marker,
                    expected.hash,
                    expected_file.game_environment.clone(),
                    expected_file.game_build.clone(),
                )
            })
            .collect();
        expected.sort();
        assert_eq!(found, expected, "{}", expected_file.path);

        let file_name = Path::new(&expected_file.path)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        let expected_session_start = expected_file
            .session_start_from_file_name
            .map(|value| NaiveDateTime::parse_from_str(&value, "%Y-%m-%dT%H:%M:%S").unwrap());
        assert_eq!(
            session_start_from_file_name(file_name),
            expected_session_start,
            "{}",
            expected_file.path
        );
    }
}

/// No pattern captures an IP address, thus each line with the marker still
/// matches its pattern with the same groups (decision 22 of the concept)
#[test]
fn the_ip_rule_keeps_the_matches_of_the_shared_log_files() {
    let rules = rules();
    let entries: Vec<ExpectedMatch> = expected_files()
        .into_iter()
        .flat_map(|file| file.matches)
        .collect();

    for entry in &entries {
        let pattern = rules.patterns.find(&entry.entry_type).unwrap();
        assert_eq!(
            rules.ip_address_rule.replace_ip_addresses(&entry.raw_line),
            entry.raw_line_with_marker
        );
        assert_eq!(
            create_log_entry_hash(&pattern.oldest_type, &entry.raw_line_with_marker),
            entry.hash
        );

        let with_marker = pattern
            .match_raw_line(&entry.raw_line_with_marker)
            .unwrap()
            .unwrap();
        let without_marker = pattern.match_raw_line(&entry.raw_line).unwrap().unwrap();
        assert_eq!(
            with_marker.get(0).unwrap().as_str(),
            entry.raw_line_with_marker
        );
        assert_eq!(
            pattern.groups(&with_marker),
            pattern.groups(&without_marker)
        );
    }

    assert!(
        entries
            .iter()
            .any(|entry| entry.raw_line != entry.raw_line_with_marker)
    );
}

#[test]
fn the_ip_rule_gives_the_expected_outputs() {
    let rules = rules();
    let rule = &rules.ip_address_rule;
    let cases = read_json::<IpAddressCasesFile>("fixtures/ip-address-marker/cases.json").cases;
    assert!(!cases.is_empty());

    for case in cases {
        assert_eq!(
            rule.replace_ip_addresses(&case.input),
            case.output,
            "{}",
            case.description
        );
        assert_eq!(
            rule.contains_ip_address(&case.input),
            case.input_contains_ip_address,
            "{}",
            case.description
        );
        assert_eq!(
            rule.contains_ip_address(&case.output),
            case.output_contains_ip_address,
            "{}",
            case.description
        );
    }
}

#[test]
fn the_hash_gives_the_expected_values() {
    let rules = rules();
    let cases = read_json::<HashCasesFile>("fixtures/log-entry-hash/cases.json").cases;
    assert!(!cases.is_empty());

    for case in cases {
        assert_eq!(
            rules.oldest_type(&case.entry_type),
            Some(case.oldest_type.as_str()),
            "{}",
            case.description
        );
        assert_eq!(
            create_log_entry_hash(&case.oldest_type, &case.raw_line_with_marker),
            case.hash,
            "{}",
            case.description
        );
    }
}
