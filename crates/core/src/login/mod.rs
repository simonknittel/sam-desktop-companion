//! The OAuth login of the desktop companion (see "Desktop companion" of the
//! concept, and "OAuth design" of `docs/architecture/mcp-server.md` of SAM):
//! the authorization code grant with PKCE in the system browser and a loopback
//! redirect, the refresh token in the credential store of the operating
//! system, the access token only in memory, and the connection tokens of the
//! runtime.
//!
//! - [`Login::open`] reads the sign-in of the SAM address at the start, with
//!   the values of [`LoginDefinitions::load`].
//! - The UI starts a login with [`Login::start_log_in`], opens the browser
//!   with [`PendingLogin::open_browser`], shows
//!   [`PendingLogin::authorize_url`] as a link when the browser did not
//!   start, and waits for [`PendingLogin::finish`]. [`Login::state`] tells
//!   each change.
//! - The runtime gets the connection tokens and the citizen of the sign-in
//!   from [`Login::connection_token_source`].
//! - The same credential store keeps the passphrase of Game Telemetry
//!   ([`load_game_telemetry_passphrase`], [`save_game_telemetry_passphrase`]).

mod connection_token;
mod credential_store;
mod definitions;
mod loopback;
mod oauth;
mod pkce;
mod redirect;
mod session;

#[cfg(test)]
mod tests;

pub use connection_token::{HttpConnectionTokenSource, IdentityError, SignedInIdentity};
pub use credential_store::{
    CredentialStore, CredentialStoreError, RefreshTokenStore, load_game_telemetry_passphrase,
    save_game_telemetry_passphrase,
};
pub use definitions::LoginDefinitions;
pub use oauth::{SamRequestError, TokenRequestError};
pub use pkce::RandomNotAvailableError;
pub use redirect::AuthorizationError;
pub use session::{
    CredentialStoreProblem, LogOutError, Login, LoginError, LoginState, LoginStatus, PendingLogin,
};
