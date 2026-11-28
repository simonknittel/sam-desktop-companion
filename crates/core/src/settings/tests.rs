use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};

use chrono::{DateTime, Utc};

use super::*;

static FOLDER_NUMBER: AtomicU32 = AtomicU32::new(0);

fn create_parent_folder() -> PathBuf {
    let parent = std::env::temp_dir().join(format!(
        "companion-core-settings-{}-{}",
        std::process::id(),
        FOLDER_NUMBER.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&parent).unwrap();
    parent
}

fn open_folder() -> SettingsFolder {
    let address = SamAddress::parse("http://localhost:3000").unwrap();
    SettingsFolder::open_in(&create_parent_folder(), &address).unwrap()
}

#[test]
fn gives_each_address_its_own_folder_name() {
    let folder_name = |text: &str| SamAddress::parse(text).unwrap().folder_name().to_owned();

    assert_eq!(folder_name("http://localhost:3000"), "http_localhost_3000");
    assert_eq!(folder_name("http://localhost:3001/"), "http_localhost_3001");
    assert_eq!(
        folder_name("https://SAM.Example.com"),
        "https_sam.example.com_443"
    );
    assert_eq!(
        folder_name("https://sam.example.com:8443"),
        "https_sam.example.com_8443"
    );
    assert_eq!(folder_name("http://127.0.0.1:3000"), "http_127.0.0.1_3000");
    assert_eq!(folder_name("http://[::1]:3000"), "http_--1_3000");
}

#[test]
fn accepts_http_only_for_a_loopback_host() {
    assert_eq!(
        SamAddress::parse("https://sam.example.com")
            .unwrap()
            .issuer(),
        "https://sam.example.com"
    );
    for loopback in [
        "http://localhost:3000",
        "http://127.0.0.1",
        "http://[::1]:3000",
    ] {
        assert!(SamAddress::parse(loopback).is_ok(), "{loopback}");
    }

    assert_eq!(
        SamAddress::parse("http://sam.example.com"),
        Err(SamAddressError::SchemeNotPermitted)
    );
    assert_eq!(
        SamAddress::parse("ftp://sam.example.com"),
        Err(SamAddressError::SchemeNotPermitted)
    );
    for with_more_parts in [
        "https://sam.example.com/app",
        "https://sam.example.com/?query=1",
        "https://user@sam.example.com",
    ] {
        assert_eq!(
            SamAddress::parse(with_more_parts),
            Err(SamAddressError::UnexpectedParts),
            "{with_more_parts}"
        );
    }
    assert_eq!(
        SamAddress::parse("sam.example.com"),
        Err(SamAddressError::NotValid)
    );
}

#[test]
fn keeps_the_runtime_id_of_the_first_start() {
    let folder = open_folder();
    let file = SettingsFile::new(&folder);

    let first_start = file.load();
    assert!(first_start.problem.is_none());

    let mut settings = first_start.settings.clone();
    settings.installation_folder = Some(PathBuf::from("StarCitizen"));
    settings.starts_with_system = true;
    settings.keeps_running_in_tray = true;
    settings.main_window = Some(WindowPlacement {
        x: -1200,
        y: 80,
        height: 900,
    });
    settings.background_notification_shown_at = Some(
        DateTime::parse_from_rfc3339("2026-11-28T10:00:00.000Z")
            .unwrap()
            .with_timezone(&Utc),
    );
    file.save(&settings).unwrap();

    let second_start = file.load();
    assert!(second_start.problem.is_none());
    assert_eq!(second_start.settings, settings);
    assert_eq!(
        second_start.settings.runtime_id,
        first_start.settings.runtime_id
    );

    let file_names: Vec<_> = fs::read_dir(folder.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(file_names, ["settings.json"], "no temporary file stays");
}

/// A file of an earlier version has no field for the run in the tray, an
/// environment folder in `log_folder`, and the field `is_runtime_started`.
/// The owner selects the installation folder again.
#[test]
fn loads_a_file_of_an_earlier_version() {
    let folder = open_folder();
    fs::write(
        folder.path().join("settings.json"),
        r#"{"version":1,"runtime_id":"7c9e6679-7425-40de-944b-e07fc1f90ae7","log_folder":"C:\\Roberts Space Industries\\StarCitizen\\LIVE","is_runtime_started":true,"starts_with_system":true}"#,
    )
    .unwrap();

    let loaded = SettingsFile::new(&folder).load();
    assert!(loaded.problem.is_none());
    assert_eq!(loaded.settings.installation_folder, None);
    assert!(!loaded.settings.keeps_running_in_tray);
    assert!(loaded.settings.starts_with_system);
}

#[test]
fn replaces_a_broken_file_with_the_defaults() {
    let folder = open_folder();
    let path = folder.path().join("settings.json");
    fs::write(&path, "{\"version\": 1, \"runtime_id\": \"not an id\"}").unwrap();
    let file = SettingsFile::new(&folder);

    let loaded = file.load();
    assert!(matches!(
        loaded.problem,
        Some(SettingsProblem::InvalidValue("runtime_id"))
    ));
    assert_eq!(loaded.settings.installation_folder, None);

    let next_start = file.load();
    assert!(next_start.problem.is_none());
    assert_eq!(next_start.settings, loaded.settings);
}

#[test]
fn refuses_a_second_copy_for_the_same_folder() {
    let folder = open_folder();

    let lock = folder.lock_single_copy().unwrap();
    assert!(matches!(
        folder.lock_single_copy(),
        Err(SingleCopyLockError::AlreadyRunning)
    ));

    drop(lock);
    assert!(folder.lock_single_copy().is_ok());
}
