//! The sign-in of the program: the login in the system browser, the access
//! token in memory, the refresh, and the log-out

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as BlockingMutex};
use std::time::Duration;

use tokio::sync::{Mutex, OnceCell, watch};
use tokio::time::Instant;
use url::Url;

use super::connection_token::{HttpConnectionTokenSource, SignedInIdentity};
use super::credential_store::{CredentialStore, CredentialStoreError, RefreshTokenStore};
use super::definitions::{LoginDefinitions, LoopbackRedirectUri};
use super::loopback::LoopbackListener;
use super::oauth::{
    self, AccessToken, AuthorizationServer, OAuthClient, RefreshToken, SamRequestError,
    TokenAnswer, TokenRequestError,
};
use super::pkce::{AuthorizationSecrets, RandomNotAvailableError};
use super::redirect::AuthorizationError;
use crate::http::HttpClient;
use crate::protocol::RuntimeId;
use crate::settings::SamAddress;

/// The time for the consent in the browser, also for a login to Discord
/// before it. The code of SAM is valid for 10 minutes.
pub const LOGIN_TIME_LIMIT: Duration = Duration::from_secs(10 * 60);

/// The Secret Service can ask the user to unlock the credential store
const CREDENTIAL_STORE_TIMEOUT: Duration = Duration::from_secs(30);

const BROWSER_START_TIMEOUT: Duration = Duration::from_secs(10);

/// The program renews the access token this time before it expires
const ACCESS_TOKEN_RENEWAL_MARGIN: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoginStatus {
    #[default]
    SignedOut,
    /// The system browser shows the consent page of SAM
    LoggingIn,
    SignedIn,
    /// The sign-in ended without a log-out in the program, for example after
    /// a sign-out in SAM or after 31 days without a refresh. The owner must
    /// log in again.
    SessionEnded,
}

/// The sign-in lasts only until the program ends (decision 36)
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CredentialStoreProblem {
    #[error("the credential store of the operating system is not available")]
    NotAvailable,
    #[error("the credential store of the operating system did not save the sign-in")]
    NotSaved,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginState {
    pub status: LoginStatus,
    /// The citizen of the sign-in, from the last answer of the connection
    /// token route. `None` before the first answer and after the end of the
    /// sign-in.
    pub identity: Option<SignedInIdentity>,
    pub credential_store_problem: Option<CredentialStoreProblem>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    #[error("the program is already signed in")]
    AlreadySignedIn,
    #[error(transparent)]
    Request(#[from] SamRequestError),
    #[error(transparent)]
    RandomNotAvailable(#[from] RandomNotAvailableError),
    #[error("the program cannot listen for the redirect of the browser")]
    ListenerNotAvailable,
    #[error("the login did not end within the time limit")]
    TimedOut,
    #[error(transparent)]
    Authorization(#[from] AuthorizationError),
    #[error(transparent)]
    TokenRequest(#[from] TokenRequestError),
    #[error("a new login or a log-out stopped this login")]
    Replaced,
}

/// The program is signed out also after an error
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LogOutError {
    /// The sign-in stays in the list of SAM until the owner signs it out
    /// there, or until it expires
    #[error("SAM did not confirm the end of the sign-in")]
    NotRevoked,
    /// The refresh token stays in the credential store. The next start reads
    /// it, and signs in again when SAM did not revoke it either.
    #[error("the credential store of the operating system did not remove the sign-in")]
    NotRemoved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AccessTokenError {
    /// Signed out, or the sign-in ended
    NotSignedIn,
    Temporary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IdentityCheck {
    Accepted,
    NotSignedIn,
    CitizenChanged,
}

struct CachedAccessToken {
    token: AccessToken,
    renew_at: Instant,
}

impl CachedAccessToken {
    fn new(answer: &TokenAnswer) -> Self {
        let lifetime = answer
            .expires_in
            .saturating_sub(ACCESS_TOKEN_RENEWAL_MARGIN)
            .max(answer.expires_in / 2);
        Self {
            token: answer.access_token.clone(),
            renew_at: Instant::now() + lifetime,
        }
    }
}

#[derive(Default)]
struct Tokens {
    refresh_token: Option<RefreshToken>,
    access_token: Option<CachedAccessToken>,
}

/// The stores block, and a timeout does not stop a write
async fn run_blocking<Output: Send + 'static>(
    task: impl FnOnce() -> Result<Output, CredentialStoreError> + Send + 'static,
) -> Result<Output, CredentialStoreError> {
    match tokio::time::timeout(CREDENTIAL_STORE_TIMEOUT, tokio::task::spawn_blocking(task)).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) | Err(_) => Err(CredentialStoreError),
    }
}

/// Writes the refresh token one write after the other. A write that started
/// after its timeout continues in its thread, thus an older write that
/// starts after a newer write does nothing.
struct StoreWriter {
    store: Arc<dyn RefreshTokenStore>,
    last_written_version: Arc<BlockingMutex<u64>>,
    next_version: AtomicU64,
}

impl StoreWriter {
    fn new(store: Arc<dyn RefreshTokenStore>) -> Self {
        Self {
            store,
            last_written_version: Arc::default(),
            next_version: AtomicU64::new(0),
        }
    }

    /// `None` removes the refresh token
    async fn write(&self, refresh_token: Option<RefreshToken>) -> Result<(), CredentialStoreError> {
        let version = self.next_version.fetch_add(1, Ordering::SeqCst) + 1;
        let store = Arc::clone(&self.store);
        let last_written_version = Arc::clone(&self.last_written_version);
        run_blocking(move || {
            let mut last_written_version = last_written_version
                .lock()
                .map_err(|_| CredentialStoreError)?;
            if *last_written_version > version {
                return Ok(());
            }
            *last_written_version = version;
            match &refresh_token {
                Some(refresh_token) => store.save(refresh_token.as_str()),
                None => store.remove(),
            }
        })
        .await
    }
}

async fn open_browser(url: String) -> bool {
    let started = tokio::time::timeout(
        BROWSER_START_TIMEOUT,
        tokio::task::spawn_blocking(move || open::that_detached(url)),
    )
    .await;
    let is_started = matches!(started, Ok(Ok(Ok(()))));
    if !is_started {
        tracing::warn!("the system browser did not start");
    }
    is_started
}

pub(super) struct LoginInner {
    address: SamAddress,
    client: OAuthClient,
    redirect_uri: LoopbackRedirectUri,
    connection_token_url: Url,
    pub(super) http: HttpClient,
    authorization_server: OnceCell<AuthorizationServer>,
    /// Also puts the refreshes one after the other: SAM revokes the sign-in
    /// when the same refresh token comes twice
    tokens: Mutex<Tokens>,
    store: Option<StoreWriter>,
    state: watch::Sender<LoginState>,
    /// Increments at each start of a login and at each log-out, thus only
    /// the last login can sign in
    login_attempt: AtomicU64,
}

impl LoginInner {
    async fn authorization_server(&self) -> Result<&AuthorizationServer, SamRequestError> {
        self.authorization_server
            .get_or_try_init(|| oauth::discover(&self.http, &self.address, &self.client))
            .await
    }

    async fn revoke(&self, refresh_token: &RefreshToken) -> Result<(), SamRequestError> {
        let server = self.authorization_server().await?;
        oauth::revoke(&self.http, server, &self.client, refresh_token).await
    }

    /// Without a credential store, the refresh token stays only in memory
    async fn save_refresh_token(&self, refresh_token: &RefreshToken) {
        let Some(store) = &self.store else {
            return;
        };
        let problem = match store.write(Some(refresh_token.clone())).await {
            Ok(()) => None,
            Err(CredentialStoreError) => {
                tracing::warn!("the credential store did not save the refresh token");
                Some(CredentialStoreProblem::NotSaved)
            }
        };
        self.state.send_if_modified(|state| {
            let is_changed = state.credential_store_problem != problem;
            state.credential_store_problem = problem;
            is_changed
        });
    }

    async fn remove_refresh_token(&self) -> Result<(), CredentialStoreError> {
        match &self.store {
            Some(store) => store.write(None).await,
            None => Ok(()),
        }
    }

    /// SAM refused the refresh token or a new access token
    async fn end_session(&self, tokens: &mut Tokens) {
        tokens.refresh_token = None;
        tokens.access_token = None;
        self.state.send_modify(|state| {
            state.status = LoginStatus::SessionEnded;
            state.identity = None;
        });
        if self.remove_refresh_token().await.is_err() {
            tracing::warn!("the credential store did not remove the refresh token");
        }
    }

    /// `refused`: the access token that SAM refused. The refresh happens only
    /// when no other request renewed that token already.
    async fn get_or_refresh_access_token(
        &self,
        refused: Option<AccessToken>,
    ) -> Result<AccessToken, AccessTokenError> {
        let mut tokens = self.tokens.lock().await;
        if let Some(cached) = &tokens.access_token
            && refused.as_ref() != Some(&cached.token)
            && Instant::now() < cached.renew_at
        {
            return Ok(cached.token.clone());
        }

        let refresh_token = tokens
            .refresh_token
            .clone()
            .ok_or(AccessTokenError::NotSignedIn)?;
        let server = self
            .authorization_server()
            .await
            .map_err(|_| AccessTokenError::Temporary)?;
        match oauth::refresh(&self.http, server, &self.client, &refresh_token).await {
            Ok(answer) => {
                // SAM already replaced the refresh token: keep the new one
                // before all other steps
                tokens.refresh_token = Some(answer.refresh_token.clone());
                tokens.access_token = Some(CachedAccessToken::new(&answer));
                self.save_refresh_token(&answer.refresh_token).await;
                Ok(answer.access_token)
            }
            Err(TokenRequestError::InvalidGrant) => {
                tracing::info!("SAM refused the refresh token: the sign-in ended");
                self.end_session(&mut tokens).await;
                Err(AccessTokenError::NotSignedIn)
            }
            Err(error) => {
                tracing::warn!(%error, "the refresh of the access token failed");
                Err(AccessTokenError::Temporary)
            }
        }
    }

    /// In a separate task: the channel stops a token request after its
    /// timeout, but a refresh must not stop after SAM replaced the refresh
    /// token
    pub(super) async fn get_access_token(
        self: &Arc<Self>,
        refused: Option<AccessToken>,
    ) -> Result<AccessToken, AccessTokenError> {
        let inner = Arc::clone(self);
        tokio::spawn(async move { inner.get_or_refresh_access_token(refused).await })
            .await
            .unwrap_or(Err(AccessTokenError::Temporary))
    }

    /// SAM also refused the access token after a refresh. Ends the sign-in
    /// only when no log-out or new login replaced the token.
    pub(super) async fn end_refused_session(self: &Arc<Self>, refused: AccessToken) {
        let inner = Arc::clone(self);
        let _ = tokio::spawn(async move {
            let mut tokens = inner.tokens.lock().await;
            let is_current = tokens
                .access_token
                .as_ref()
                .is_some_and(|cached| cached.token == refused);
            if !is_current {
                return;
            }
            let refresh_token = tokens.refresh_token.clone();
            inner.end_session(&mut tokens).await;
            drop(tokens);
            if let Some(refresh_token) = refresh_token {
                let _ = inner.revoke(&refresh_token).await;
            }
        })
        .await;
    }

    /// Accepts only the citizen of the first answer of the sign-in, so that
    /// the runtime never uploads with the local access layer of a different
    /// citizen
    pub(super) fn check_identity(&self, identity: SignedInIdentity) -> IdentityCheck {
        let mut check = IdentityCheck::Accepted;
        self.state.send_if_modified(|state| {
            if state.status != LoginStatus::SignedIn {
                check = IdentityCheck::NotSignedIn;
                return false;
            }
            match &state.identity {
                Some(current) if *current == identity => return false,
                Some(current) if current.citizen_id != identity.citizen_id => {
                    check = IdentityCheck::CitizenChanged;
                }
                _ => {}
            }
            state.identity = Some(identity);
            true
        });
        check
    }

    async fn sign_in(
        self: &Arc<Self>,
        attempt: u64,
        answer: TokenAnswer,
    ) -> Result<(), LoginError> {
        let mut tokens = self.tokens.lock().await;
        if self.login_attempt.load(Ordering::SeqCst) != attempt {
            let inner = Arc::clone(self);
            tokio::spawn(async move {
                let _ = inner.revoke(&answer.refresh_token).await;
            });
            return Err(LoginError::Replaced);
        }

        tokens.refresh_token = Some(answer.refresh_token.clone());
        tokens.access_token = Some(CachedAccessToken::new(&answer));
        self.state.send_modify(|state| {
            state.status = LoginStatus::SignedIn;
            state.identity = None;
        });
        self.save_refresh_token(&answer.refresh_token).await;
        Ok(())
    }

    async fn log_out(&self) -> Result<(), LogOutError> {
        self.login_attempt.fetch_add(1, Ordering::SeqCst);
        let mut tokens = self.tokens.lock().await;
        let refresh_token = tokens.refresh_token.take();
        tokens.access_token = None;
        self.state.send_modify(|state| {
            state.status = LoginStatus::SignedOut;
            state.identity = None;
        });
        let removal = self.remove_refresh_token().await;
        drop(tokens);

        let revocation = match &refresh_token {
            Some(refresh_token) => self.revoke(refresh_token).await,
            None => Ok(()),
        };
        if revocation.is_err() {
            tracing::warn!("SAM did not confirm the revocation of the sign-in");
        }
        if removal.is_err() {
            tracing::warn!("the credential store did not remove the refresh token");
        }
        // The local problem first: when both steps failed, the next start
        // signs in again with the refresh token
        match (removal, revocation) {
            (Err(_), _) => Err(LogOutError::NotRemoved),
            (Ok(()), Err(_)) => Err(LogOutError::NotRevoked),
            (Ok(()), Ok(())) => Ok(()),
        }
    }
}

/// The sign-in of one SAM address. Clones share the sign-in.
#[derive(Clone)]
pub struct Login {
    inner: Arc<LoginInner>,
}

impl Login {
    /// Opens the credential store of the operating system and reads the
    /// sign-in of the address. Without a credential store, the sign-in lasts
    /// only until the program ends.
    pub async fn open(address: SamAddress, definitions: LoginDefinitions) -> Self {
        let opened = {
            let address = address.clone();
            run_blocking(move || CredentialStore::open(&address)).await
        };
        let store: Option<Arc<dyn RefreshTokenStore>> = match opened {
            Ok(store) => Some(Arc::new(store)),
            Err(CredentialStoreError) => {
                tracing::warn!("the credential store of the operating system is not available");
                None
            }
        };
        Self::open_with_store(address, definitions, store).await
    }

    /// With a different store of the refresh token, for example in a test
    pub async fn open_with_store(
        address: SamAddress,
        definitions: LoginDefinitions,
        store: Option<Arc<dyn RefreshTokenStore>>,
    ) -> Self {
        let mut state = LoginState::default();
        let mut tokens = Tokens::default();
        match &store {
            None => state.credential_store_problem = Some(CredentialStoreProblem::NotAvailable),
            Some(store) => {
                let store = Arc::clone(store);
                match run_blocking(move || store.load()).await {
                    Ok(Some(text)) => match RefreshToken::parse(text) {
                        Some(refresh_token) => {
                            tokens.refresh_token = Some(refresh_token);
                            state.status = LoginStatus::SignedIn;
                        }
                        None => tracing::warn!("the stored refresh token is not valid"),
                    },
                    Ok(None) => {}
                    Err(CredentialStoreError) => {
                        tracing::warn!("the credential store did not give the refresh token");
                        state.credential_store_problem = Some(CredentialStoreProblem::NotAvailable);
                    }
                }
            }
        }

        Self {
            inner: Arc::new(LoginInner {
                client: OAuthClient::new(&address, &definitions),
                connection_token_url: address.url_of_path(&definitions.connection_token_path),
                redirect_uri: definitions.redirect_uri,
                address,
                http: HttpClient::default(),
                authorization_server: OnceCell::new(),
                tokens: Mutex::new(tokens),
                store: store.map(StoreWriter::new),
                state: watch::Sender::new(state),
                login_attempt: AtomicU64::new(0),
            }),
        }
    }

    pub fn address(&self) -> &SamAddress {
        &self.inner.address
    }

    /// A receiver of the state. `changed()` and `wait_for()` tell about each
    /// change.
    pub fn state(&self) -> watch::Receiver<LoginState> {
        self.inner.state.subscribe()
    }

    /// Opens the consent page of SAM in the system browser and listens for
    /// the redirect. A new login replaces a login that did not finish.
    pub async fn start_log_in(&self) -> Result<PendingLogin, LoginError> {
        if self.inner.state.borrow().status == LoginStatus::SignedIn {
            return Err(LoginError::AlreadySignedIn);
        }
        let attempt = self.inner.login_attempt.fetch_add(1, Ordering::SeqCst) + 1;

        let server = self.inner.authorization_server().await?;
        let secrets = AuthorizationSecrets::create()?;
        let listener = LoopbackListener::bind(&self.inner.redirect_uri)
            .await
            .map_err(|_| LoginError::ListenerNotAvailable)?;
        let authorize_url = oauth::create_authorization_url(
            server,
            &self.inner.client,
            listener.redirect_uri(),
            &secrets,
        );

        let mut result = Ok(());
        self.inner.state.send_if_modified(|state| {
            if state.status == LoginStatus::SignedIn {
                result = Err(LoginError::AlreadySignedIn);
                return false;
            }
            if self.inner.login_attempt.load(Ordering::SeqCst) != attempt {
                result = Err(LoginError::Replaced);
                return false;
            }
            state.status = LoginStatus::LoggingIn;
            true
        });
        result?;

        tracing::info!("the login started");
        let is_browser_started = open_browser(authorize_url.to_string()).await;
        Ok(PendingLogin {
            inner: Arc::clone(&self.inner),
            attempt,
            listener: Some(listener),
            secrets,
            authorize_url: authorize_url.into(),
            is_browser_started,
        })
    }

    /// Revokes the sign-in in SAM and removes the refresh token. A login that
    /// did not finish stops.
    pub async fn log_out(&self) -> Result<(), LogOutError> {
        let inner = Arc::clone(&self.inner);
        // In a separate task, so that a cancelled caller does not stop the
        // log-out between its steps
        tokio::spawn(async move { inner.log_out().await })
            .await
            .unwrap_or(Err(LogOutError::NotRevoked))
    }

    /// The connection tokens of the runtime with this sign-in
    pub fn connection_token_source(&self, runtime_id: RuntimeId) -> HttpConnectionTokenSource {
        let url = self.inner.connection_token_url.clone();
        HttpConnectionTokenSource::new(Arc::clone(&self.inner), url, runtime_id)
    }
}

/// A login that waits for the redirect of the browser. A drop stops it.
pub struct PendingLogin {
    inner: Arc<LoginInner>,
    attempt: u64,
    /// `None` only during `finish()`
    listener: Option<LoopbackListener>,
    secrets: AuthorizationSecrets,
    authorize_url: String,
    is_browser_started: bool,
}

impl PendingLogin {
    /// The consent page of SAM. The UI shows it as a link when the browser
    /// did not start. Never write it into a log: it contains the `state`.
    pub fn authorize_url(&self) -> &str {
        &self.authorize_url
    }

    pub fn is_browser_started(&self) -> bool {
        self.is_browser_started
    }

    /// Waits for the redirect at most [`LOGIN_TIME_LIMIT`], and exchanges the
    /// code for the tokens. The browser then shows the result.
    pub async fn finish(mut self) -> Result<(), LoginError> {
        let result = self.wait_and_sign_in().await;
        match &result {
            Ok(()) => tracing::info!("the login succeeded"),
            Err(error) => tracing::info!(%error, "the login failed"),
        }
        result
    }

    async fn wait_and_sign_in(&mut self) -> Result<(), LoginError> {
        let listener = self.listener.take().ok_or(LoginError::Replaced)?;
        let server = self.inner.authorization_server().await?.clone();
        let redirect_uri = listener.redirect_uri().to_owned();

        let (result, browser_answer) = tokio::time::timeout(
            LOGIN_TIME_LIMIT,
            listener.wait_for_redirect(self.secrets.state.clone(), server.issuer.clone()),
        )
        .await
        .map_err(|_| LoginError::TimedOut)?;
        let code = result?;

        let answer = oauth::exchange_code(
            &self.inner.http,
            &server,
            &self.inner.client,
            &code,
            &self.secrets.code_verifier,
            &redirect_uri,
        )
        .await?;
        self.inner.sign_in(self.attempt, answer).await?;
        browser_answer.send(true);
        Ok(())
    }
}

impl Drop for PendingLogin {
    fn drop(&mut self) {
        let attempt = self.attempt;
        let inner = &self.inner;
        inner.state.send_if_modified(|state| {
            let is_current = inner.login_attempt.load(Ordering::SeqCst) == attempt;
            if !is_current || state.status != LoginStatus::LoggingIn {
                return false;
            }
            state.status = LoginStatus::SignedOut;
            true
        });
    }
}
