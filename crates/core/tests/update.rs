//! The check and the installation of an update against a local web server.
//!
//! The fixtures have a signature of a test key: `minisign -S` with the
//! secret key of `fixtures/update/test-key.pub`. The secret key is not in the
//! repository. To change a fixture, make a new test key pair with
//! `minisign -G -W`, replace `test-key.pub`, and sign each manifest again.
//! `release-manifest.json.other-key.minisig` has the signature of a
//! different key.

// Always true for an integration test. Clippy then accepts `unwrap()` also
// in the helper functions (see `clippy.toml`).
#![cfg(test)]

use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use companion_core::update::{
    CheckError, InstallError, ManifestError, Platform, ReleaseVersion, TrustedKeys, UpdateClient,
};
use futures_util::stream;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Bytes, Frame};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use url::Url;

const TEST_KEY: &str = include_str!("fixtures/update/test-key.pub");
const MANIFEST: &str = include_str!("fixtures/update/release-manifest.json");
const SIGNATURE: &str = include_str!("fixtures/update/release-manifest.json.minisig");
const OTHER_KEY_SIGNATURE: &str =
    include_str!("fixtures/update/release-manifest.json.other-key.minisig");
const SCHEMA_2_MANIFEST: &str = include_str!("fixtures/update/release-manifest-schema-2.json");
const SCHEMA_2_SIGNATURE: &str =
    include_str!("fixtures/update/release-manifest-schema-2.json.minisig");
const OTHER_PLATFORM_MANIFEST: &str =
    include_str!("fixtures/update/release-manifest-other-platform.json");
const OTHER_PLATFORM_SIGNATURE: &str =
    include_str!("fixtures/update/release-manifest-other-platform.json.minisig");

/// The program file of the manifests: its size and its SHA-256 are in each
/// manifest
const NEW_PROGRAM: &[u8] = b"the program of version 1.2.0\n";
const CURRENT_PROGRAM: &[u8] = b"the program of version 1.1.9\n";

/// The files of a release folder. Without a content length, thus the client
/// cannot stop before the download.
struct FakeReleases {
    base_url: Url,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
}

impl FakeReleases {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = Url::parse(&format!(
            "http://{}/releases/latest/download/",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let served_files = Arc::clone(&files);
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let files = Arc::clone(&served_files);
                tokio::spawn(async move {
                    let service = service_fn(move |request: Request<_>| {
                        let file = request
                            .uri()
                            .path()
                            .strip_prefix("/releases/latest/download/")
                            .and_then(|name| files.lock().unwrap().get(name).cloned());
                        async move { Ok::<_, Infallible>(create_response(file)) }
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), service)
                        .await;
                });
            }
        });
        Self { base_url, files }
    }

    fn serve(&self, manifest: &str, signature: &str, program: &[u8]) {
        let mut files = self.files.lock().unwrap();
        files.insert("release-manifest.json".to_owned(), manifest.into());
        files.insert("release-manifest.json.minisig".to_owned(), signature.into());
        let platform = Platform::current().unwrap();
        files.insert(platform.file_name().to_owned(), program.to_vec());
    }

    fn client(&self, current_version: &str) -> UpdateClient {
        UpdateClient::new(
            self.base_url.clone(),
            TrustedKeys::from_public_key_files(&[TEST_KEY]).unwrap(),
            Platform::current().unwrap(),
            ReleaseVersion::parse(current_version).unwrap(),
        )
    }
}

fn create_response(file: Option<Vec<u8>>) -> Response<BoxBody<Bytes, Infallible>> {
    let Some(file) = file else {
        let mut response = Response::new(BodyExt::boxed(http_body_util::Empty::new()));
        *response.status_mut() = StatusCode::NOT_FOUND;
        return response;
    };
    let frames = stream::iter([Ok::<_, Infallible>(Frame::data(Bytes::from(file)))]);
    Response::new(BodyExt::boxed(StreamBody::new(frames)))
}

/// A folder in the temporary folder that the drop removes
struct TemporaryFolder(PathBuf);

impl TemporaryFolder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "companion-core-update-{name}-{}",
            std::process::id()
        ));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TemporaryFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn offers_only_a_newer_release_with_a_signature_of_a_trusted_key() {
    let releases = FakeReleases::start().await;
    releases.serve(MANIFEST, SIGNATURE, NEW_PROGRAM);

    let update = releases.client("1.1.9").check().await.unwrap().unwrap();
    assert_eq!(update.version.to_string(), "1.2.0");
    assert_eq!(
        update.notes_url.as_str(),
        "https://github.com/simonknittel/sam-desktop-companion/releases/tag/v1.2.0"
    );
    for equal_or_newer in ["1.2.0", "1.3.0"] {
        assert_eq!(
            releases.client(equal_or_newer).check().await,
            Ok(None),
            "{equal_or_newer}"
        );
    }

    let client = releases.client("1.1.9");
    let refusal = async |manifest: &str, signature: &str| {
        releases.serve(manifest, signature, NEW_PROGRAM);
        client.check().await.unwrap_err()
    };
    let changed_manifest = MANIFEST.replace("1.2.0", "1.9.0");
    assert_eq!(
        refusal(&changed_manifest, SIGNATURE).await,
        CheckError::Manifest(ManifestError::SignatureNotValid)
    );
    assert_eq!(
        refusal(MANIFEST, OTHER_KEY_SIGNATURE).await,
        CheckError::Manifest(ManifestError::SignatureNotValid)
    );
    assert_eq!(
        refusal(SCHEMA_2_MANIFEST, SCHEMA_2_SIGNATURE).await,
        CheckError::Manifest(ManifestError::UnknownSchema)
    );
    assert_eq!(
        refusal(OTHER_PLATFORM_MANIFEST, OTHER_PLATFORM_SIGNATURE).await,
        CheckError::Manifest(ManifestError::NoFileForPlatform)
    );

    releases.files.lock().unwrap().clear();
    assert_eq!(client.check().await, Err(CheckError::NotReachable));
}

/// On Linux, the program file is the AppImage, and it stays executable
#[tokio::test]
async fn replaces_the_program_file_only_with_the_file_of_the_manifest() {
    let folder = TemporaryFolder::new("install");
    let platform = Platform::current().unwrap();
    let program_file = folder.0.join(platform.file_name());
    fs::write(&program_file, CURRENT_PROGRAM).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&program_file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let releases = FakeReleases::start().await;
    let client = releases.client("1.1.9");

    let refusal = async |program: &[u8]| {
        releases.serve(MANIFEST, SIGNATURE, program);
        let error = client.install(&program_file).await.unwrap_err();
        assert_eq!(fs::read(&program_file).unwrap(), CURRENT_PROGRAM);
        // Without the download
        assert_eq!(fs::read_dir(&folder.0).unwrap().count(), 1);
        error
    };
    let mut other_program = NEW_PROGRAM.to_vec();
    other_program[0] = b'T';
    assert!(matches!(
        refusal(&other_program).await,
        InstallError::Sha256NotValid
    ));
    let shorter_program = &NEW_PROGRAM[..NEW_PROGRAM.len() - 1];
    assert!(matches!(
        refusal(shorter_program).await,
        InstallError::SizeNotValid
    ));
    let longer_program = [NEW_PROGRAM, b"\n"].concat();
    assert!(matches!(
        refusal(&longer_program).await,
        InstallError::TooLarge
    ));

    // For example the download of a different copy of the program: the
    // installation does not use or remove it
    releases.serve(MANIFEST, SIGNATURE, NEW_PROGRAM);
    let mut other_download = program_file.as_os_str().to_owned();
    other_download.push(".update-download");
    let other_download = PathBuf::from(other_download);
    fs::write(&other_download, "the download of a different copy").unwrap();
    assert!(matches!(
        client.install(&program_file).await,
        Err(InstallError::DownloadFileNotCreated(_))
    ));
    assert_eq!(fs::read(&program_file).unwrap(), CURRENT_PROGRAM);
    assert_eq!(
        fs::read(&other_download).unwrap(),
        b"the download of a different copy"
    );
    fs::remove_file(&other_download).unwrap();

    let installed = client.install(&program_file).await.unwrap();
    assert_eq!(installed, ReleaseVersion::parse("1.2.0"));
    assert_eq!(fs::read(&program_file).unwrap(), NEW_PROGRAM);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&program_file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
}
