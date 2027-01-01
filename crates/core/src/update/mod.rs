//! The updates of the program (see `docs/updates.md`): the check of the
//! signed release manifest, the download of the program file of the
//! platform, and the replacement of the program file. The program installs
//! an update only after a click of the owner.

mod manifest;
mod program_file;
#[cfg(test)]
mod tests;
mod version;

use std::error::Error;
use std::io;
use std::path::Path;
use std::time::Duration;

use reqwest::{Client, Response};
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;
use url::Url;

pub use manifest::{AvailableUpdate, KeyNotValidError, ManifestError};
pub use program_file::remove_leftover_files;
pub use version::ReleaseVersion;

use crate::http::{client_builder, read_body};
use manifest::{Platform, ReleaseFile, TrustedKeys, read_manifest};
#[cfg(not(windows))]
use program_file::copy_permissions;
use program_file::{create_download_file, download_path, file_sha256, replace_program_file};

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

/// For the manifest and its signature, from the start of the connection to
/// the end of the answer
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The waits before the next attempts of a request. Some networks reset a part
/// of the connections, and the next attempt succeeds.
const RETRY_DELAYS: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];

/// For each read
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// For the download of the program file, from the start of the connection
/// to the end of the answer. A slow network needs minutes for the download,
/// but a server that sends one byte before each read timeout must not keep
/// the installation running for ever.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);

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
    /// The folder of the program file is not writable, or the download file
    /// exists, for example the download of a different copy of the program
    #[error("the download file was not made in the folder of the program file")]
    DownloadFileNotCreated(#[source] io::Error),
    /// Also after the download timeout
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
    #[error("the downloaded file was not read")]
    NotRead(#[source] io::Error),
    #[error("the program file was not replaced")]
    NotReplaced(#[source] io::Error),
}

/// Not after a timeout, because the next attempt can take the same time, and
/// not after an answer that stays the same, for example 404
fn can_try_again(error: &reqwest::Error) -> bool {
    !error.is_timeout() && error.status().is_none_or(|status| status.is_server_error())
}

/// Without the URL: GitHub redirects to an address with a signature
fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut description = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        description.push_str(": ");
        description.push_str(&cause.to_string());
        source = cause.source();
    }
    description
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
    fn new(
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
        // Does not remove an existing file: the start of the program removes
        // the download of an earlier installation
        let download_path = download_path(program_file);
        let download_file = create_download_file(&download_path)
            .await
            .map_err(InstallError::DownloadFileNotCreated)?;

        let result = self
            .download_and_replace(update.file, download_file, &download_path, program_file)
            .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&download_path).await;
        }
        result.map(|()| Some(update.version))
    }

    /// It closes `download_file` before it returns, thus `install` can
    /// remove the file after an error
    async fn download_and_replace(
        &self,
        release_file: ReleaseFile,
        mut download_file: tokio::fs::File,
        download_path: &Path,
        program_file: &Path,
    ) -> Result<(), InstallError> {
        self.download(release_file.size, &mut download_file).await?;
        let download_file = download_file.into_std().await;
        let download_path = download_path.to_path_buf();
        let program_file = program_file.to_path_buf();
        tokio::task::spawn_blocking(move || {
            verify_and_replace(
                &program_file,
                download_file,
                &download_path,
                &release_file.sha256,
            )
        })
        .await
        .unwrap_or_else(|_| {
            Err(InstallError::NotReplaced(io::Error::other(
                "the replacement stopped",
            )))
        })
    }

    async fn client(&self) -> Result<&Client, CheckError> {
        self.http
            .get_or_try_init(|| async {
                // GitHub redirects to the storage of the files. Each redirect
                // of an https address must also use https.
                client_builder()
                    .await
                    .map_err(|_| CheckError::Client)?
                    .https_only(self.base_url.scheme() == "https")
                    .read_timeout(READ_TIMEOUT)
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

    /// Tries again after a lost connection and after a server error, and logs
    /// the reason of the last error
    async fn request(&self, file_name: &str, timeout: Duration) -> Result<Response, CheckError> {
        let mut retry_delays = RETRY_DELAYS.into_iter();
        loop {
            let error = match self
                .get(file_name)
                .await?
                .timeout(timeout)
                .send()
                .await
                .and_then(Response::error_for_status)
            {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            let retry_delay = if can_try_again(&error) {
                retry_delays.next()
            } else {
                None
            };
            let Some(retry_delay) = retry_delay else {
                let reason = describe(error);
                tracing::info!(file_name, reason, "the release address gave no file");
                return Err(CheckError::NotReachable);
            };
            tokio::time::sleep(retry_delay).await;
        }
    }

    async fn get_small_file(
        &self,
        file_name: &str,
        maximum_bytes: usize,
    ) -> Result<Vec<u8>, CheckError> {
        let response = self.request(file_name, REQUEST_TIMEOUT).await?;
        read_body(response, maximum_bytes)
            .await
            .map_err(|_| CheckError::NotReachable)
    }

    /// Stops at the first byte above `size` of the manifest, and after
    /// `DOWNLOAD_TIMEOUT`
    async fn download(&self, size: u64, output: &mut tokio::fs::File) -> Result<(), InstallError> {
        let mut response = self
            .request(self.platform.file_name(), DOWNLOAD_TIMEOUT)
            .await
            .map_err(|error| match error {
                CheckError::NotReachable => InstallError::DownloadFailed,
                error => error.into(),
            })?;
        if response
            .content_length()
            .is_some_and(|length| length > size)
        {
            return Err(InstallError::TooLarge);
        }

        let mut received_size: u64 = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| InstallError::DownloadFailed)?
        {
            received_size += chunk.len() as u64;
            if received_size > size {
                return Err(InstallError::TooLarge);
            }
            output
                .write_all(&chunk)
                .await
                .map_err(InstallError::NotWritten)?;
        }
        if received_size != size {
            return Err(InstallError::SizeNotValid);
        }
        output.sync_all().await.map_err(InstallError::NotWritten)
    }
}

/// It blocks the thread. The SHA-256 comes from the file on disk after the
/// last write, immediately before the replacement: thus a download file that
/// changed after the download, for example through a different copy of the
/// program, does not replace the program file.
fn verify_and_replace(
    program_file: &Path,
    download_file: std::fs::File,
    download_path: &Path,
    sha256: &str,
) -> Result<(), InstallError> {
    #[cfg(not(windows))]
    copy_permissions(program_file, &download_file).map_err(InstallError::NotReplaced)?;
    drop(download_file);
    if file_sha256(download_path).map_err(InstallError::NotRead)? != sha256 {
        return Err(InstallError::Sha256NotValid);
    }
    replace_program_file(program_file, download_path).map_err(InstallError::NotReplaced)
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
