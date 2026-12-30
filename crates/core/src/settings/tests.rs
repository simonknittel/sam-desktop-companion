use std::fs;
use std::path::PathBuf;

use chrono::{DateTime, Utc};

use super::*;
use crate::test_support::TemporaryFolder;

/// The settings folder in a temporary parent folder, which the drop removes
fn open_folder() -> (TemporaryFolder, SettingsFolder) {
    let parent = TemporaryFolder::new("settings");
    let address = SamAddress::parse("http://localhost:3000").unwrap();
    let folder = SettingsFolder::open_in(parent.root(), &address).unwrap();
    (parent, folder)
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
fn takes_all_three_urls_from_the_command_line_or_none() {
    let urls = [
        "http://localhost:3000",
        "http://localhost:5240",
        "http://localhost:5230",
    ];
    let arguments = urls.map(|url| Some(url.to_owned()));

    let address = SamAddress::resolve(&arguments).unwrap();
    assert_eq!(address.urls(), urls);
    assert_eq!(
        address.auth_url_of_path("/token").as_str(),
        "http://localhost:5240/token"
    );
    assert_eq!(
        address.api_url_of_path("/token").as_str(),
        "http://localhost:5230/token"
    );
    let is_auth_url = |text: &str| address.is_auth_url(&url::Url::parse(text).unwrap());
    assert!(is_auth_url("http://localhost:5240/token"));
    assert!(!is_auth_url("http://localhost:3000/token"));
    assert!(!is_auth_url("http://localhost:5230/token"));

    for missing in 0..urls.len() {
        let mut incomplete = arguments.clone();
        incomplete[missing] = None;
        assert_eq!(
            SamAddress::resolve(&incomplete),
            Err(SamAddressError::NotComplete)
        );
    }
}

#[test]
fn accepts_http_only_for_a_loopback_host() {
    assert_eq!(
        SamAddress::parse("https://sam.example.com")
            .unwrap()
            .origin(),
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
    let (_parent, folder) = open_folder();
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
    settings.update_notification_version = Some("0.3.0".to_owned());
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

#[test]
fn replaces_a_broken_file_with_the_defaults() {
    let (_parent, folder) = open_folder();
    let path = folder.path().join("settings.json");
    fs::write(&path, "{\"version\": 1, \"runtime_id\": \"not an id\"}").unwrap();
    let file = SettingsFile::new(&folder);

    let loaded = file.load();
    assert!(matches!(
        loaded.problem,
        Some(JsonFileProblem::InvalidValue("runtime_id"))
    ));
    assert_eq!(loaded.settings.installation_folder, None);

    let next_start = file.load();
    assert!(next_start.problem.is_none());
    assert_eq!(next_start.settings, loaded.settings);
}

#[test]
fn refuses_a_second_copy_for_the_same_folder() {
    let (_parent, folder) = open_folder();

    let lock = folder.lock_single_copy().unwrap();
    assert!(matches!(
        folder.lock_single_copy(),
        Err(SingleCopyLockError::AlreadyRunning)
    ));

    drop(lock);
    assert!(folder.lock_single_copy().is_ok());
}
