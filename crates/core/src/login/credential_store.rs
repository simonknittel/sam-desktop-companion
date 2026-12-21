//! The refresh token (decision 36 of the Remote Control Program) and the
//! passphrase of Game Telemetry in the credential store of the operating
//! system: the Windows Credential Manager, or the Secret Service on Linux

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use keyring_core::Entry;

use crate::grpc::GameTelemetryPassphrase;
use crate::settings::SamAddress;

/// The Secret Service can ask the user to unlock the credential store
const CREDENTIAL_STORE_TIMEOUT: Duration = Duration::from_secs(30);

/// The service of the entries. The user of an entry of a refresh token is
/// the SAM address, thus each SAM address has its own entry.
const CREDENTIAL_SERVICE: &str = "SAM Desktop Companion";

/// The user of the entry of the passphrase. The passphrase is a setting of
/// the game on this computer, thus all SAM addresses use the same entry. A
/// SAM address is a URL, thus it is never this user.
const PASSPHRASE_USER: &str = "Game Telemetry";

/// No details: the errors of the stores can contain the name of the user
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the credential store of the operating system is not available")]
pub struct CredentialStoreError;

/// The storage of the refresh token of one SAM address. The methods block,
/// thus the login calls them in a blocking thread.
pub(crate) trait RefreshTokenStore: Send + Sync + 'static {
    /// `None` when the store has no refresh token
    fn load(&self) -> Result<Option<String>, CredentialStoreError>;
    fn save(&self, refresh_token: &str) -> Result<(), CredentialStoreError>;
    /// Also succeeds when the store has no refresh token
    fn remove(&self) -> Result<(), CredentialStoreError>;
}

/// The entry of a SAM address in the credential store of the operating
/// system
#[derive(Debug)]
pub(crate) struct CredentialStore {
    entry: Entry,
}

#[cfg(windows)]
fn open_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Ok(windows_native_keyring_store::Store::new()?)
}

#[cfg(target_os = "linux")]
fn open_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Ok(zbus_secret_service_keyring_store::Store::new()?)
}

/// On Windows, `Local` keeps the entry on this computer: a roaming profile
/// must not copy it to a different computer, because each refresh token is
/// valid for one use. On Linux, the label shows in the tools of the Secret
/// Service.
fn create_modifiers(label: &str) -> HashMap<&'static str, &str> {
    if cfg!(windows) {
        HashMap::from([("persistence", "Local")])
    } else {
        HashMap::from([("label", label)])
    }
}

/// The stores block, and a timeout does not stop a write
pub(super) async fn run_blocking<Output: Send + 'static>(
    task: impl FnOnce() -> Result<Output, CredentialStoreError> + Send + 'static,
) -> Result<Output, CredentialStoreError> {
    match tokio::time::timeout(CREDENTIAL_STORE_TIMEOUT, tokio::task::spawn_blocking(task)).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) | Err(_) => Err(CredentialStoreError),
    }
}

impl CredentialStore {
    /// Blocks: on Linux, it connects to the Secret Service
    pub fn open(address: &SamAddress) -> Result<Self, CredentialStoreError> {
        Self::open_entry(
            address.issuer(),
            &format!("{CREDENTIAL_SERVICE} ({address})"),
        )
    }

    /// The entry of the passphrase of Game Telemetry. Blocks like `open()`.
    fn open_passphrase() -> Result<Self, CredentialStoreError> {
        Self::open_entry(
            PASSPHRASE_USER,
            &format!("{CREDENTIAL_SERVICE} ({PASSPHRASE_USER})"),
        )
    }

    fn open_entry(user: &str, label: &str) -> Result<Self, CredentialStoreError> {
        let store = open_store().map_err(|_| CredentialStoreError)?;
        let entry = store
            .build(CREDENTIAL_SERVICE, user, Some(&create_modifiers(label)))
            .map_err(|_| CredentialStoreError)?;
        Ok(Self { entry })
    }
}

impl RefreshTokenStore for CredentialStore {
    fn load(&self) -> Result<Option<String>, CredentialStoreError> {
        match self.entry.get_password() {
            Ok(refresh_token) => Ok(Some(refresh_token)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(_) => Err(CredentialStoreError),
        }
    }

    fn save(&self, refresh_token: &str) -> Result<(), CredentialStoreError> {
        self.entry
            .set_password(refresh_token)
            .map_err(|_| CredentialStoreError)
    }

    fn remove(&self) -> Result<(), CredentialStoreError> {
        match self.entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(_) => Err(CredentialStoreError),
        }
    }
}

/// Reads the passphrase of Game Telemetry from the credential store. `None`
/// when the store has no passphrase, or a passphrase that is not valid.
pub async fn load_game_telemetry_passphrase()
-> Result<Option<GameTelemetryPassphrase>, CredentialStoreError> {
    let text = run_blocking(|| CredentialStore::open_passphrase()?.load()).await?;
    let Some(text) = text else {
        return Ok(None);
    };
    match GameTelemetryPassphrase::parse(&text) {
        Ok(passphrase) => Ok(Some(passphrase)),
        Err(error) => {
            tracing::warn!(%error, "the stored passphrase of Game Telemetry is not valid");
            Ok(None)
        }
    }
}

/// Writes the passphrase of Game Telemetry into the credential store, in
/// place of the previous passphrase
pub async fn save_game_telemetry_passphrase(
    passphrase: GameTelemetryPassphrase,
) -> Result<(), CredentialStoreError> {
    run_blocking(move || CredentialStore::open_passphrase()?.save(passphrase.as_str())).await
}
