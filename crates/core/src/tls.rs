//! The TLS configuration of the clients of the program (the channel and the
//! HTTP clients): rustls with ring and the root certificates of the operating
//! system

use std::sync::Arc;

use rustls::{ClientConfig, RootCertStore};
use tokio::sync::OnceCell;

/// Certificates that the owner adds while the program runs count only after
/// a restart
static CLIENT_CONFIGURATION: OnceCell<Arc<ClientConfig>> = OnceCell::const_new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TlsConfigurationError {
    #[error("the root certificates of the operating system are not available")]
    RootCertificatesNotAvailable,
    #[error("the TLS configuration failed")]
    Configuration,
}

/// The configuration of all clients. The first call reads the root
/// certificates, a call after an error tries again.
pub(crate) async fn client_configuration() -> Result<Arc<ClientConfig>, TlsConfigurationError> {
    CLIENT_CONFIGURATION
        .get_or_try_init(|| async { load_client_configuration().await.map(Arc::new) })
        .await
        .cloned()
}

/// Reads the root certificates in a blocking thread, because the read takes
/// some time
async fn load_client_configuration() -> Result<ClientConfig, TlsConfigurationError> {
    let certificates = tokio::task::spawn_blocking(rustls_native_certs::load_native_certs)
        .await
        .map_err(|_| TlsConfigurationError::RootCertificatesNotAvailable)?;
    let mut root_certificates = RootCertStore::empty();
    let (added_count, _ignored_count) =
        root_certificates.add_parsable_certificates(certificates.certs);
    if added_count == 0 {
        return Err(TlsConfigurationError::RootCertificatesNotAvailable);
    }

    Ok(
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(|_| TlsConfigurationError::Configuration)?
            .with_root_certificates(root_certificates)
            .with_no_client_auth(),
    )
}
