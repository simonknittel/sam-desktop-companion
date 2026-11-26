//! The refresh token in the credential store of the operating system
//! (decision 36 of the Remote Control Program): the Windows Credential
//! Manager, or the Secret Service on Linux

use std::collections::HashMap;
use std::sync::Arc;

use keyring_core::Entry;

use crate::settings::SamAddress;

/// The service of the entries. The user of an entry is the SAM address, thus
/// each SAM address has its own entry.
const CREDENTIAL_SERVICE: &str = "SAM Desktop Companion";

/// No details: the errors of the stores can contain the name of the user
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the credential store of the operating system is not available")]
pub struct CredentialStoreError;

/// The storage of the refresh token of one SAM address. The methods block,
/// thus the login calls them in a blocking thread.
pub trait RefreshTokenStore: Send + Sync + 'static {
    /// `None` when the store has no refresh token
    fn load(&self) -> Result<Option<String>, CredentialStoreError>;
    fn save(&self, refresh_token: &str) -> Result<(), CredentialStoreError>;
    /// Also succeeds when the store has no refresh token
    fn remove(&self) -> Result<(), CredentialStoreError>;
}

/// The entry of a SAM address in the credential store of the operating
/// system
#[derive(Debug)]
pub struct CredentialStore {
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

#[cfg(not(any(windows, target_os = "linux")))]
fn open_store() -> keyring_core::Result<Arc<keyring_core::CredentialStore>> {
    Err(keyring_core::Error::NotSupportedByStore(
        "the program supports only Windows and Linux".to_owned(),
    ))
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

impl CredentialStore {
    /// Blocks: on Linux, it connects to the Secret Service
    pub fn open(address: &SamAddress) -> Result<Self, CredentialStoreError> {
        let store = open_store().map_err(|_| CredentialStoreError)?;
        let label = format!("{CREDENTIAL_SERVICE} ({address})");
        let entry = store
            .build(
                CREDENTIAL_SERVICE,
                address.issuer(),
                Some(&create_modifiers(&label)),
            )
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
