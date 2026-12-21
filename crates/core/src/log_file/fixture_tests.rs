//! The tests with the shared test data of SAM (see `shared/fixtures/README.md`).
//! The Rust connector must give the same results as the TypeScript connector.

use std::path::{Path, PathBuf};

use chrono::{NaiveDateTime, SecondsFormat};
use serde::Deserialize;

use super::file_system::{FileSystemLogFile, find_installation_folder, list_log_files};
use super::log_entry_hash::create_log_entry_hash;
use super::reader::{LogFile, LogFileReader};
use super::selection::session_start_from_file_name;
use super::test_support::{rules, shared_path};
use crate::test_support::TemporaryFolder;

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

#[derive(Deserialize)]
struct FolderLayoutsFile {
    cases: Vec<FolderLayout>,
}

#[derive(Deserialize)]
struct FolderLayout {
    description: String,
    files: Vec<String>,
    selections: Vec<FolderSelection>,
}

/// Without `browser_runtime`: the values of the browser runtime
#[derive(Deserialize)]
struct FolderSelection {
    selected_folder: String,
    environment_folders: Vec<String>,
    log_files: Vec<String>,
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
fn gives_the_expected_matches_of_the_shared_log_files() {
    let expected_files = expected_files();
    assert!(!expected_files.is_empty());

    for expected_file in expected_files {
        let path = shared_path("fixtures/log-files").join(&expected_file.path);
        let file = FileSystemLogFile::from_path(path).unwrap();
        let result = LogFileReader::new(rules()).read(&[file], || false);
        assert_eq!(result.failed_file_count, 0);

        let mut found: Vec<MatchFields> = result
            .matches
            .into_iter()
            .map(|found| {
                (
                    found.line_number,
                    found.entry_type,
                    found.event_at.to_rfc3339_opts(SecondsFormat::Millis, true),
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

#[test]
fn finds_the_log_files_of_each_shared_folder_layout() {
    let layouts = read_json::<FolderLayoutsFile>("fixtures/log-folder-layouts/cases.json").cases;
    assert!(!layouts.is_empty());

    for layout in layouts {
        let root = TemporaryFolder::new("folder-layout");
        for file in &layout.files {
            root.write(file, "");
        }
        let paths = |relative_paths: &[String]| -> Vec<PathBuf> {
            let mut paths: Vec<PathBuf> = relative_paths
                .iter()
                .map(|relative_path| root.path(relative_path))
                .collect();
            paths.sort();
            paths
        };

        for selection in &layout.selections {
            let description = format!("{}: {}", layout.description, selection.selected_folder);
            let Some(installation) =
                find_installation_folder(&root.path(&selection.selected_folder))
            else {
                assert!(selection.environment_folders.is_empty(), "{description}");
                assert!(selection.log_files.is_empty(), "{description}");
                continue;
            };
            let listing = list_log_files(&installation).unwrap();
            assert_eq!(
                listing.environment_folders,
                paths(&selection.environment_folders),
                "{description}"
            );
            let mut files: Vec<PathBuf> = listing
                .files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect();
            files.sort();
            assert_eq!(files, paths(&selection.log_files), "{description}");
            assert_eq!(listing.failed_file_count, 0, "{description}");
        }

        assert_eq!(find_installation_folder(&root.path("missing folder")), None);
        assert!(list_log_files(&root.path("missing folder")).is_err());
    }
}
