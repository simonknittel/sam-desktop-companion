//! The updates of the program (see `docs/updates.md`): the check of the
//! signed release manifest, the download of the program file of the
//! platform, and the replacement of the program file. The program installs
//! an update only after a click of the owner.

mod manifest;
mod program_file;
mod version;

use std::io;
use std::path::Path;
use std::time::Duration;

use reqwest::{Client, Response};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;
use url::Url;

pub use manifest::{AvailableUpdate, KeyNotValidError, ManifestError, Platform, TrustedKeys};
pub use program_file::remove_leftover_files;
pub use version::ReleaseVersion;

use crate::http::{USER_AGENT, read_body};
use crate::tls::load_client_configuration;
use manifest::{ReleaseFile, read_manifest};
use program_file::{download_path, replace_program_file};

/// The page of the newest release, for a download by hand
pub const DOWNLOAD_PAGE_URL: &str =
    "https://github.com/simonknittel/sam-desktop-companion/releases/latest";

/// GitHub gives the files of the newest published release at this address,
/// never a draft or a pre-release. It is not the API of GitHub, thus it has
/// no rate limit.
#[cfg(not(debug_assertions))]
const RELEASE_BASE_URL: &str =
    "https://github.com/simonknittel/sam-desktop-companion/releases/latest/download/";

/// Only debug builds read it, for a test with a local web server. Without
/// it, a debug build does not look for updates.
#[cfg(debug_assertions)]
const BASE_URL_VARIABLE: &str = "SAM_DESKTOP_COMPANION_UPDATE_BASE_URL";

/// Only debug builds read it: one more trusted key for the test, the second
/// line of a `.pub` file of minisign
#[cfg(debug_assertions)]
const PUBLIC_KEY_VARIABLE: &str = "SAM_DESKTOP_COMPANION_UPDATE_PUBLIC_KEY";

const MANIFEST_FILE_NAME: &str = "release-manifest.json";
const SIGNATURE_FILE_NAME: &str = "release-manifest.json.minisig";

/// Far above the size of the manifest and of its signature, so that a
/// broken answer cannot fill the memory
const MAXIMUM_MANIFEST_BYTES: usize = 64 * 1024;
const MAXIMUM_SIGNATURE_BYTES: usize = 4 * 1024;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// For the manifest and its signature, from the start of the connection to
/// the end of the answer
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// For each read. The download of the program file has no total timeout,
/// because a slow network needs minutes for it.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum UpdateConfigurationError {
    #[error("the version of the program is not a release version")]
    VersionNotValid,
    #[error(transparent)]
    KeyNotValid(#[from] KeyNotValidError),
    #[error("the release address is not valid")]
    BaseUrlNotValid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CheckError {
    #[error("the HTTP client cannot be made")]
    Client,
    #[error("the release address gave no valid answer")]
    NotReachable,
    #[error(transparent)]
    Manifest(#[from] ManifestError),
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    Check(#[from] CheckError),
    /// The program cannot replace its file: the owner must download the new
    /// release by hand
    #[error("the folder of the program file is not writable")]
    FolderNotWritable(#[source] io::Error),
    #[error("the download of the program file did not end")]
    DownloadFailed,
    #[error("the downloaded file is larger than the size of the manifest")]
    TooLarge,
    #[error("the downloaded file does not have the size of the manifest")]
    SizeNotValid,
    #[error("the downloaded file does not have the SHA-256 of the manifest")]
    Sha256NotValid,
    #[error("the downloaded file was not written")]
    NotWritten(#[source] io::Error),
    #[error("the program file was not replaced")]
    NotReplaced(#[source] io::Error),
}

/// The client of the releases of the program
pub struct UpdateClient {
    /// With a `/` at the end of the path
    base_url: Url,
    trusted_keys: TrustedKeys,
    platform: Platform,
    current_version: ReleaseVersion,
    http: OnceCell<Client>,
}

impl UpdateClient {
    /// `base_url`: the folder of the release files
    pub fn new(
        mut base_url: Url,
        trusted_keys: TrustedKeys,
        platform: Platform,
        current_version: ReleaseVersion,
    ) -> Self {
        // `Url::join` replaces the last part of a path without a `/` at its
        // end
        if !base_url.path().ends_with('/') {
            let path = format!("{}/", base_url.path());
            base_url.set_path(&path);
        }
        Self {
            base_url,
            trusted_keys,
            platform,
            current_version,
            http: OnceCell::new(),
        }
    }

    /// The client of the releases of this program. None when the program
    /// does not look for updates: on a platform without releases, and in a
    /// debug build without `SAM_DESKTOP_COMPANION_UPDATE_BASE_URL`.
    pub fn for_this_program() -> Result<Option<Self>, UpdateConfigurationError> {
        let Some(platform) = Platform::current() else {
            return Ok(None);
        };
        let current_version =
            ReleaseVersion::current().ok_or(UpdateConfigurationError::VersionNotValid)?;
        let trusted_keys = TrustedKeys::release()?;
        #[cfg(debug_assertions)]
        let Some((base_url, trusted_keys)) = test_release_source(trusted_keys)? else {
            return Ok(None);
        };
        #[cfg(not(debug_assertions))]
        let base_url =
            Url::parse(RELEASE_BASE_URL).map_err(|_| UpdateConfigurationError::BaseUrlNotValid)?;
        Ok(Some(Self::new(
            base_url,
            trusted_keys,
            platform,
            current_version,
        )))
    }

    pub fn current_version(&self) -> ReleaseVersion {
        self.current_version
    }

    /// None when the newest release is not newer than this program
    pub async fn check(&self) -> Result<Option<AvailableUpdate>, CheckError> {
        let manifest = self
            .get_small_file(MANIFEST_FILE_NAME, MAXIMUM_MANIFEST_BYTES)
            .await?;
        let signature = self
            .get_small_file(SIGNATURE_FILE_NAME, MAXIMUM_SIGNATURE_BYTES)
            .await?;
        let signature =
            String::from_utf8(signature).map_err(|_| ManifestError::SignatureNotValid)?;
        Ok(read_manifest(
            &manifest,
            &signature,
            &self.trusted_keys,
            self.platform,
            self.current_version,
        )?)
    }

    /// Gets the manifest again, because the release address gives the files
    /// of the newest release, also when it is newer than the release of the
    /// offer. Downloads the program file of the platform into the folder of
    /// `program_file`, verifies its size and its SHA-256, and replaces
    /// `program_file`. After an error, `program_file` is the previous
    /// program. Gives the installed version, or None when the newest release
    /// is not newer than this program.
    pub async fn install(
        &self,
        program_file: &Path,
    ) -> Result<Option<ReleaseVersion>, InstallError> {
        let Some(update) = self.check().await? else {
            return Ok(None);
        };
        let download_path = download_path(program_file);
        let download_file = tokio::fs::File::create(&download_path)
            .await
            .map_err(InstallError::FolderNotWritable)?;

        let mut result = self.download(&update.file, download_file).await;
        if result.is_ok() {
            let program_file = program_file.to_path_buf();
            let new_file = download_path.clone();
            result =
                tokio::task::spawn_blocking(move || replace_program_file(&program_file, &new_file))
                    .await
                    .unwrap_or_else(|_| Err(io::Error::other("the replacement stopped")))
                    .map_err(InstallError::NotReplaced);
        }
        if result.is_err() {
            let _ = tokio::fs::remove_file(&download_path).await;
        }
        result.map(|()| Some(update.version))
    }

    async fn client(&self) -> Result<&Client, CheckError> {
        self.http
            .get_or_try_init(|| async {
                let tls_configuration = load_client_configuration()
                    .await
                    .map_err(|_| CheckError::Client)?;
                // GitHub redirects to the storage of the files. Each redirect
                // of an https address must also use https.
                Client::builder()
                    .tls_backend_preconfigured(tls_configuration)
                    .https_only(self.base_url.scheme() == "https")
                    .connect_timeout(CONNECT_TIMEOUT)
                    .read_timeout(READ_TIMEOUT)
                    .user_agent(USER_AGENT)
                    .build()
                    .map_err(|_| CheckError::Client)
            })
            .await
    }

    async fn get(&self, file_name: &str) -> Result<reqwest::RequestBuilder, CheckError> {
        let url = self
            .base_url
            .join(file_name)
            .map_err(|_| CheckError::NotReachable)?;
        Ok(self.client().await?.get(url))
    }

    async fn get_small_file(
        &self,
        file_name: &str,
        maximum_bytes: usize,
    ) -> Result<Vec<u8>, CheckError> {
        let response = self
            .get(file_name)
            .await?
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .and_then(Response::error_for_status)
            .map_err(|_| CheckError::NotReachable)?;
        read_body(response, maximum_bytes)
            .await
            .map_err(|_| CheckError::NotReachable)
    }

    /// Stops at the first byte above the size of the manifest
    async fn download(
        &self,
        release_file: &ReleaseFile,
        mut output: tokio::fs::File,
    ) -> Result<(), InstallError> {
        let mut response = self
            .get(release_file.name)
            .await?
            .send()
            .await
            .and_then(Response::error_for_status)
            .map_err(|_| InstallError::DownloadFailed)?;
        if response
            .content_length()
            .is_some_and(|length| length > release_file.size)
        {
            return Err(InstallError::TooLarge);
        }

        let mut hasher = Sha256::new();
        let mut size: u64 = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| InstallError::DownloadFailed)?
        {
            size += chunk.len() as u64;
            if size > release_file.size {
                return Err(InstallError::TooLarge);
            }
            hasher.update(&chunk);
            output
                .write_all(&chunk)
                .await
                .map_err(InstallError::NotWritten)?;
        }
        if size != release_file.size {
            return Err(InstallError::SizeNotValid);
        }
        if hasher.finalize()[..] != release_file.sha256[..] {
            return Err(InstallError::Sha256NotValid);
        }
        output.sync_all().await.map_err(InstallError::NotWritten)
    }
}

/// The release address and the trusted keys of a debug build, from the
/// environment
#[cfg(debug_assertions)]
fn test_release_source(
    mut trusted_keys: TrustedKeys,
) -> Result<Option<(Url, TrustedKeys)>, UpdateConfigurationError> {
    let variable = |name| std::env::var(name).ok().filter(|value| !value.is_empty());
    let Some(base_url) = variable(BASE_URL_VARIABLE) else {
        return Ok(None);
    };
    let base_url = Url::parse(&base_url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or(UpdateConfigurationError::BaseUrlNotValid)?;
    if let Some(key) = variable(PUBLIC_KEY_VARIABLE) {
        trusted_keys.add_base64_key(&key)?;
    }
    Ok(Some((base_url, trusted_keys)))
}
