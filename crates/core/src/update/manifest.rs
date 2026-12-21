//! The release manifest: the version of a release and the SHA-256 and the
//! size of each program file, with a minisign signature of a release key

use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use url::Url;

use super::version::ReleaseVersion;
use crate::protocol::is_lowercase_hexadecimal_digit;

/// The public keys of the releases, one file for each key. The release
/// workflow signs with one of them. Add a new key here in a release before
/// the release workflow signs with it (see `docs/updates.md`).
const RELEASE_PUBLIC_KEY_FILES: &[&str] =
    &[include_str!("../../../../release-keys/44EAF1961F92DD8.pub")];

/// The only schema that this program knows. A manifest of a different schema
/// is not valid for this program.
const MANIFEST_SCHEMA: u64 = 1;

/// Far above the size of the program files. A manifest with a larger size is
/// not valid.
const MAXIMUM_PROGRAM_BYTES: u64 = 512 * 1024 * 1024;

/// The number of hexadecimal digits of a SHA-256
const SHA256_LENGTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ManifestError {
    #[error("no trusted key verifies the signature of the manifest")]
    SignatureNotValid,
    #[error("the manifest is not valid JSON of the expected structure")]
    NotValid,
    #[error("the schema of the manifest is not known")]
    UnknownSchema,
    #[error("the manifest has no valid file for the platform of this program")]
    NoFileForPlatform,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a public key of the releases is not valid")]
pub struct KeyNotValidError;

/// The operating system and the processor of a program file
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Platform {
    WindowsX86_64,
    LinuxX86_64,
}

impl Platform {
    /// None on a platform without releases
    pub fn current() -> Option<Self> {
        if cfg!(all(windows, target_arch = "x86_64")) {
            Some(Self::WindowsX86_64)
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some(Self::LinuxX86_64)
        } else {
            None
        }
    }

    fn manifest_name(self) -> &'static str {
        match self {
            Self::WindowsX86_64 => "windows-x86_64",
            Self::LinuxX86_64 => "linux-x86_64",
        }
    }

    /// The name of the program file in each release. The release address
    /// gives the file of the newest release with this name.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::WindowsX86_64 => "sam-desktop-companion.exe",
            Self::LinuxX86_64 => "sam-desktop-companion-x86_64.AppImage",
        }
    }
}

/// The public keys that the program accepts for the signature of a manifest
#[derive(Clone, Debug)]
pub(super) struct TrustedKeys(Vec<PublicKey>);

impl TrustedKeys {
    /// The compiled-in keys of the releases
    pub fn release() -> Result<Self, KeyNotValidError> {
        Self::from_public_key_files(RELEASE_PUBLIC_KEY_FILES)
    }

    /// Each text is the content of a `.pub` file of minisign
    pub(super) fn from_public_key_files(files: &[&str]) -> Result<Self, KeyNotValidError> {
        files
            .iter()
            .map(|file| PublicKey::decode(file).map_err(|_| KeyNotValidError))
            .collect::<Result<_, _>>()
            .map(Self)
    }

    /// `key`: the second line of a `.pub` file of minisign
    pub fn add_base64_key(&mut self, key: &str) -> Result<(), KeyNotValidError> {
        let key = PublicKey::from_base64(key.trim()).map_err(|_| KeyNotValidError)?;
        self.0.push(key);
        Ok(())
    }

    /// Only the prehashed signatures of current minisign versions. The
    /// signature tells the key id, thus only the key with this id can verify
    /// it.
    fn verify(&self, bytes: &[u8], signature: &str) -> Result<(), ManifestError> {
        let signature =
            Signature::decode(signature).map_err(|_| ManifestError::SignatureNotValid)?;
        let allow_legacy = false;
        self.0
            .iter()
            .any(|key| key.verify(bytes, &signature, allow_legacy).is_ok())
            .then_some(())
            .ok_or(ManifestError::SignatureNotValid)
    }
}

/// The program file of a release for one platform. Its name is the file
/// name of the platform.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReleaseFile {
    pub size: u64,
    /// 64 hexadecimal digits in lowercase letters, like `sha256sum`
    pub sha256: String,
}

/// A release with a version that is higher than the version of this program
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: ReleaseVersion,
    /// The release notes, always with https
    pub notes_url: Url,
    pub(crate) file: ReleaseFile,
}

/// Unknown fields have no effect, thus a later release can add fields
/// without a new schema
#[derive(Deserialize)]
struct ManifestSchema {
    schema: u64,
}

#[derive(Deserialize)]
struct StoredManifest {
    version: String,
    notes_url: String,
    files: Vec<StoredFile>,
}

#[derive(Deserialize)]
struct StoredFile {
    platform: String,
    name: String,
    size: u64,
    sha256: String,
}

/// Verifies the signature before it reads the manifest. None when the
/// version of the manifest is not higher than `current_version`: thus nobody
/// can give an older signed release as an update.
pub(crate) fn read_manifest(
    bytes: &[u8],
    signature: &str,
    trusted_keys: &TrustedKeys,
    platform: Platform,
    current_version: ReleaseVersion,
) -> Result<Option<AvailableUpdate>, ManifestError> {
    trusted_keys.verify(bytes, signature)?;

    let schema: ManifestSchema =
        serde_json::from_slice(bytes).map_err(|_| ManifestError::NotValid)?;
    if schema.schema != MANIFEST_SCHEMA {
        return Err(ManifestError::UnknownSchema);
    }
    let manifest: StoredManifest =
        serde_json::from_slice(bytes).map_err(|_| ManifestError::NotValid)?;
    let version = ReleaseVersion::parse(&manifest.version).ok_or(ManifestError::NotValid)?;
    if version <= current_version {
        return Ok(None);
    }
    let notes_url = Url::parse(&manifest.notes_url)
        .ok()
        .filter(|url| url.scheme() == "https")
        .ok_or(ManifestError::NotValid)?;

    let mut files = manifest
        .files
        .iter()
        .filter(|file| file.platform == platform.manifest_name());
    let (Some(file), None) = (files.next(), files.next()) else {
        return Err(ManifestError::NoFileForPlatform);
    };
    let file = check_file(file, platform).ok_or(ManifestError::NoFileForPlatform)?;
    Ok(Some(AvailableUpdate {
        version,
        notes_url,
        file,
    }))
}

/// The program downloads only the file name of the platform, thus a
/// manifest cannot select a different address
fn check_file(file: &StoredFile, platform: Platform) -> Option<ReleaseFile> {
    let is_sha256 = file.sha256.len() == SHA256_LENGTH
        && file.sha256.bytes().all(is_lowercase_hexadecimal_digit);
    (file.name == platform.file_name()
        && (1..=MAXIMUM_PROGRAM_BYTES).contains(&file.size)
        && is_sha256)
        .then(|| ReleaseFile {
            size: file.size,
            sha256: file.sha256.clone(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_release_keys_are_valid() {
        assert_eq!(
            TrustedKeys::release().unwrap().0.len(),
            RELEASE_PUBLIC_KEY_FILES.len()
        );
    }

    /// The release workflow and the program must trust the same keys
    #[test]
    fn the_release_keys_are_the_files_of_the_folder() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../release-keys");
        let mut folder_files: Vec<String> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| std::fs::read_to_string(entry.unwrap().path()).unwrap())
            .collect();
        let mut listed_files = RELEASE_PUBLIC_KEY_FILES.to_vec();
        folder_files.sort();
        listed_files.sort();
        assert_eq!(folder_files, listed_files);
    }

    #[test]
    fn accepts_only_a_sha256_in_lowercase_letters() {
        let hash = "7c1f668681f24e3096d8e7b2ab6bebd52a489731b3a8ce9bd3b954e117430b7c";
        let platform = Platform::LinuxX86_64;
        let check = |sha256: &str| {
            let file = StoredFile {
                platform: platform.manifest_name().to_owned(),
                name: platform.file_name().to_owned(),
                size: 1,
                sha256: sha256.to_owned(),
            };
            check_file(&file, platform).map(|file| file.sha256)
        };
        assert_eq!(check(hash).as_deref(), Some(hash));
        assert_eq!(check(&hash.to_uppercase()), None);
        assert_eq!(check(&hash[..62]), None);
        assert_eq!(check(&hash.replacen("7c", "+1", 1)), None);
    }
}
