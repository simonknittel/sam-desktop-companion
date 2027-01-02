//! The TLS configuration of the clients of the program (the channel and the
//! HTTP clients): rustls with ring. The operating system decides which
//! certificates are valid.
//!
//! Windows downloads a root certificate only when a program asks Windows to
//! check a certificate. Thus a list of the installed root certificates is not
//! complete, and the program must not check the certificates with such a list.

use std::sync::Arc;

use rustls::ClientConfig;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::sync::OnceCell;

static CLIENT_CONFIGURATION: OnceCell<Arc<ClientConfig>> = OnceCell::const_new();

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the TLS configuration failed")]
pub(crate) struct TlsConfigurationError;

/// The configuration of all clients. A call after an error tries again.
pub(crate) async fn client_configuration() -> Result<Arc<ClientConfig>, TlsConfigurationError> {
    CLIENT_CONFIGURATION
        .get_or_try_init(|| async {
            // On Linux, it reads the root certificates, and the read takes
            // some time
            tokio::task::spawn_blocking(create_client_configuration)
                .await
                .map_err(|_| TlsConfigurationError)?
                .map(Arc::new)
                .map_err(|error| {
                    tracing::error!(%error, "the TLS configuration failed");
                    TlsConfigurationError
                })
        })
        .await
        .cloned()
}

fn create_client_configuration() -> Result<ClientConfig, rustls::Error> {
    Ok(
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()?
            .with_platform_verifier()?
            .with_no_client_auth(),
    )
}
