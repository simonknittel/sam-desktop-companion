//! The login against a fake SAM, with an HTTP client in place of the
//! browser

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex as BlockingMutex, MutexGuard};
use std::time::Duration;

use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::header::{AUTHORIZATION, LOCATION};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use url::Url;

use super::credential_store::{CredentialStore, RefreshTokenStore};
use super::pkce::{AuthorizationSecrets, create_code_challenge};
use super::redirect::{AuthorizationError, RedirectCheck, check_redirect};
use super::*;
use crate::channel::{ConnectionTokenError, ConnectionTokenSource, RelayUrl};
use crate::protocol::RuntimeId;
use crate::settings::SamAddress;

const STATE: &str = "state-of-this-login-with-43-characters-0000";
const ISSUER: &str = "https://sam.example.com";
const RUNTIME_ID: &str = "0b9f8a52-6d3e-4c55-9b7a-2f1c4d8e6a10";
const FIRST_CITIZEN_ID: &str = "citizen-1";
const WAIT_TIMEOUT: Duration = Duration::from_secs(5);

fn check(query: &str) -> RedirectCheck {
    check_redirect(query, STATE, ISSUER)
}

fn finished_with(error: AuthorizationError) -> RedirectCheck {
    RedirectCheck::Finished(Err(error))
}

#[test]
fn makes_the_code_challenge_of_rfc_7636() {
    // Appendix B of RFC 7636
    assert_eq!(
        create_code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );

    let secrets = AuthorizationSecrets::create().unwrap();
    let other_secrets = AuthorizationSecrets::create().unwrap();
    for value in [&secrets.code_verifier, &secrets.state] {
        assert_eq!(value.len(), 43);
        assert!(
            value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        );
    }
    assert_eq!(
        secrets.code_challenge,
        create_code_challenge(&secrets.code_verifier)
    );
    assert_ne!(secrets.code_verifier, secrets.state);
    assert_ne!(secrets.code_verifier, other_secrets.code_verifier);
}

#[test]
fn accepts_only_the_redirect_of_this_login() {
    let iss = "iss=https%3A%2F%2Fsam.example.com";
    let RedirectCheck::Finished(Ok(code)) = check(&format!("code=the-code&state={STATE}&{iss}"))
    else {
        panic!("expected a code");
    };
    assert_eq!(code.as_str(), "the-code");

    for not_for_this_login in [
        format!("code=the-code&{iss}"),
        format!("code=the-code&state=a-different-state&{iss}"),
        format!("code=the-code&state={STATE}&state={STATE}&{iss}"),
        format!("code=the-code&code=other-code&state={STATE}&{iss}"),
    ] {
        assert_eq!(
            check(&not_for_this_login),
            RedirectCheck::NotForThisLogin,
            "{not_for_this_login}"
        );
    }

    assert_eq!(
        check(&format!("code=the-code&state={STATE}")),
        finished_with(AuthorizationError::IssuerNotValid)
    );
    assert_eq!(
        check(&format!(
            "code=the-code&state={STATE}&iss=https%3A%2F%2Fother.example.com"
        )),
        finished_with(AuthorizationError::IssuerNotValid)
    );
    assert_eq!(
        check(&format!("error=access_denied&state={STATE}&{iss}")),
        finished_with(AuthorizationError::AccessDenied)
    );
    assert_eq!(
        check(&format!("error=invalid_scope&state={STATE}&{iss}")),
        finished_with(AuthorizationError::Refused("invalid_scope".to_owned()))
    );
    assert_eq!(
        check(&format!("error=%3Cscript%3E&state={STATE}&{iss}")),
        finished_with(AuthorizationError::Refused("unknown".to_owned()))
    );
    assert_eq!(
        check(&format!("state={STATE}&{iss}")),
        finished_with(AuthorizationError::NoValidCode)
    );
}

/// The refresh token in memory
#[derive(Default)]
struct MemoryStore {
    refresh_token: BlockingMutex<Option<String>>,
}

impl MemoryStore {
    fn get(&self) -> Option<String> {
        self.refresh_token.lock().unwrap().clone()
    }
}

impl RefreshTokenStore for MemoryStore {
    fn load(&self) -> Result<Option<String>, CredentialStoreError> {
        Ok(self.get())
    }

    fn save(&self, refresh_token: &str) -> Result<(), CredentialStoreError> {
        *self.refresh_token.lock().unwrap() = Some(refresh_token.to_owned());
        Ok(())
    }

    fn remove(&self) -> Result<(), CredentialStoreError> {
        *self.refresh_token.lock().unwrap() = None;
        Ok(())
    }
}

struct FakeSamState {
    /// The only refresh token that SAM accepts. Each refresh replaces it.
    refresh_token: String,
    access_token: String,
    token_number: u32,
    /// The refresh tokens of the refresh requests, in their order
    used_refresh_tokens: Vec<String>,
    /// SAM refuses each refresh token, like after a sign-out in SAM
    is_grant_revoked: bool,
    refresh_delay: Duration,
    /// The next answers of the connection token route. Then the route
    /// accepts only the current access token.
    route_answers: VecDeque<(StatusCode, String)>,
    citizen_id: String,
    relay_url: Option<String>,
    revoked_tokens: Vec<String>,
    /// The document of the SAM address with the addresses of the services
    configuration: Value,
    /// The metadata of the authentication service
    metadata: Value,
    /// The code challenge and the redirect URI of the last consent
    consent: Option<(String, String)>,
}

/// The code of each consent
const AUTHORIZATION_CODE: &str = "the-code";

#[derive(Clone, Copy)]
enum FakeHost {
    App,
    AuthenticationService,
    ApiService,
}

/// The three hosts of SAM, each on its own port. Each host answers only its
/// own paths.
struct FakeSam {
    address: SamAddress,
    state: Arc<BlockingMutex<FakeSamState>>,
}

fn create_response(status: StatusCode, body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() = status;
    response
}

fn get_field<'a>(form: &'a [(String, String)], name: &str) -> &'a str {
    form.iter()
        .find(|(field, _)| field == name)
        .map(|(_, value)| value.as_str())
        .unwrap_or_default()
}

fn refuse_grant() -> Response<Full<Bytes>> {
    create_response(
        StatusCode::BAD_REQUEST,
        json!({ "error": "invalid_grant" }).to_string(),
    )
}

/// Each request for a consent or for tokens names the client and the resource
fn check_client(state: &FakeSamState, form: &[(String, String)]) {
    assert_eq!(get_field(form, "client_id"), "sam-desktop-companion");
    assert_eq!(
        get_field(form, "resource"),
        state.configuration["resource"].as_str().unwrap()
    );
}

/// The consent of the owner: SAM sends the browser to the redirect URI of
/// the program
fn give_consent(state: &mut FakeSamState, query: &str) -> Response<Full<Bytes>> {
    let query: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();
    assert_eq!(get_field(&query, "response_type"), "code");
    assert_eq!(get_field(&query, "code_challenge_method"), "S256");
    check_client(state, &query);
    let redirect_uri = get_field(&query, "redirect_uri");
    state.consent = Some((
        get_field(&query, "code_challenge").to_owned(),
        redirect_uri.to_owned(),
    ));

    let mut location = Url::parse(redirect_uri).unwrap();
    location
        .query_pairs_mut()
        .append_pair("code", AUTHORIZATION_CODE)
        .append_pair("state", get_field(&query, "state"))
        .append_pair("iss", state.metadata["issuer"].as_str().unwrap());
    let mut response = create_response(StatusCode::FOUND, String::new());
    response
        .headers_mut()
        .insert(LOCATION, location.as_str().parse().unwrap());
    response
}

/// Accepts the code once, only with the redirect URI and the code verifier
/// of the consent
fn exchange_code(state: &mut FakeSamState, form: &[(String, String)]) -> Response<Full<Bytes>> {
    let Some((code_challenge, redirect_uri)) = state.consent.take() else {
        return refuse_grant();
    };
    if get_field(form, "code") != AUTHORIZATION_CODE
        || get_field(form, "redirect_uri") != redirect_uri
        || create_code_challenge(get_field(form, "code_verifier")) != code_challenge
    {
        return refuse_grant();
    }
    issue_tokens(state)
}

fn refresh_tokens(state: &mut FakeSamState, form: &[(String, String)]) -> Response<Full<Bytes>> {
    let refresh_token = get_field(form, "refresh_token").to_owned();
    state.used_refresh_tokens.push(refresh_token.clone());
    // The reuse of an old refresh token revokes the grant
    if state.is_grant_revoked || refresh_token != state.refresh_token {
        state.is_grant_revoked = true;
        return refuse_grant();
    }
    issue_tokens(state)
}

fn issue_tokens(state: &mut FakeSamState) -> Response<Full<Bytes>> {
    state.token_number += 1;
    state.refresh_token = format!("refresh-{}", state.token_number);
    state.access_token = format!("access-{}", state.token_number);
    create_response(
        StatusCode::OK,
        json!({
            "access_token": state.access_token,
            "token_type": "Bearer",
            "expires_in": 3600,
            "refresh_token": state.refresh_token,
            "scope": "remote_control_program",
        })
        .to_string(),
    )
}

fn answer_route(state: &mut FakeSamState, authorization: Option<&str>) -> Response<Full<Bytes>> {
    if let Some((status, body)) = state.route_answers.pop_front() {
        return create_response(status, body);
    }
    if authorization != Some(format!("Bearer {}", state.access_token).as_str()) {
        return create_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "invalid_token" }).to_string(),
        );
    }
    create_response(
        StatusCode::OK,
        json!({
            "token": "connection-token",
            "relay_url": state.relay_url,
            "citizen_id": state.citizen_id,
        })
        .to_string(),
    )
}

async fn answer(
    request: Request<Incoming>,
    state: &BlockingMutex<FakeSamState>,
    host: FakeHost,
) -> Response<Full<Bytes>> {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let authorization = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = request.into_body().collect().await.unwrap().to_bytes();
    let form: Vec<(String, String)> = url::form_urlencoded::parse(&body)
        .map(|(name, value)| (name.into_owned(), value.into_owned()))
        .collect();

    match (host, method, path.as_str()) {
        (
            FakeHost::App,
            Method::GET,
            "/api/remote-control-program/desktop-companion/configuration",
        ) => create_response(
            StatusCode::OK,
            state.lock().unwrap().configuration.to_string(),
        ),
        (
            FakeHost::AuthenticationService,
            Method::GET,
            "/.well-known/oauth-authorization-server",
        ) => create_response(StatusCode::OK, state.lock().unwrap().metadata.to_string()),
        (FakeHost::AuthenticationService, Method::GET, "/authorize") => {
            give_consent(&mut state.lock().unwrap(), &query)
        }
        (FakeHost::AuthenticationService, Method::POST, "/token") => {
            let delay = state.lock().unwrap().refresh_delay;
            tokio::time::sleep(delay).await;
            let mut state = state.lock().unwrap();
            check_client(&state, &form);
            match get_field(&form, "grant_type") {
                "authorization_code" => exchange_code(&mut state, &form),
                "refresh_token" => refresh_tokens(&mut state, &form),
                grant_type => panic!("unexpected grant type {grant_type}"),
            }
        }
        (FakeHost::AuthenticationService, Method::POST, "/revoke") => {
            state
                .lock()
                .unwrap()
                .revoked_tokens
                .push(get_field(&form, "token").to_owned());
            create_response(StatusCode::OK, String::new())
        }
        (FakeHost::ApiService, Method::POST, "/remote-control-program/connection-token") => {
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
                json!({ "runtime_id": RUNTIME_ID })
            );
            answer_route(&mut state.lock().unwrap(), authorization.as_deref())
        }
        _ => create_response(StatusCode::NOT_FOUND, String::new()),
    }
}

/// A listener on a random port, and its origin
async fn bind_host() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    (listener, origin)
}

fn serve_host(listener: TcpListener, state: Arc<BlockingMutex<FakeSamState>>, host: FakeHost) {
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let state = Arc::clone(&state);
            tokio::spawn(async move {
                let service = service_fn(move |request| {
                    let state = Arc::clone(&state);
                    async move { Ok::<_, Infallible>(answer(request, &state, host).await) }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
}

impl FakeSam {
    async fn start() -> Self {
        let (app, app_origin) = bind_host().await;
        let (authentication_service, issuer) = bind_host().await;
        let (api_service, api_origin) = bind_host().await;
        let state = Arc::new(BlockingMutex::new(FakeSamState {
            refresh_token: "refresh-0".to_owned(),
            access_token: String::new(),
            token_number: 0,
            used_refresh_tokens: Vec::new(),
            is_grant_revoked: false,
            refresh_delay: Duration::ZERO,
            route_answers: VecDeque::new(),
            citizen_id: FIRST_CITIZEN_ID.to_owned(),
            relay_url: Some("ws://127.0.0.1:1/".to_owned()),
            revoked_tokens: Vec::new(),
            configuration: json!({
                "issuer": issuer,
                "resource": format!("{api_origin}/remote-control-program"),
                "connection_token_url":
                    format!("{api_origin}/remote-control-program/connection-token"),
                "unknown_field": true,
            }),
            metadata: json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "revocation_endpoint": format!("{issuer}/revoke"),
                "code_challenge_methods_supported": ["S256"],
            }),
            consent: None,
        }));

        serve_host(app, Arc::clone(&state), FakeHost::App);
        serve_host(
            authentication_service,
            Arc::clone(&state),
            FakeHost::AuthenticationService,
        );
        serve_host(api_service, Arc::clone(&state), FakeHost::ApiService);

        Self {
            address: SamAddress::parse(&app_origin).unwrap(),
            state,
        }
    }

    fn state(&self) -> MutexGuard<'_, FakeSamState> {
        self.state.lock().unwrap()
    }

    fn answer_route_with(&self, status: StatusCode, body: &str) {
        self.state()
            .route_answers
            .push_back((status, body.to_owned()));
    }

    /// A sign-in with the refresh token `refresh-0`
    async fn open_login(&self) -> (Login, Arc<MemoryStore>) {
        let store = Arc::new(MemoryStore::default());
        store.save("refresh-0").unwrap();
        let login = Login::open_with_store(
            self.address.clone(),
            LoginDefinitions::load().unwrap(),
            Some(Arc::clone(&store) as Arc<dyn RefreshTokenStore>),
        )
        .await;
        assert_eq!(login.state().borrow().status, LoginStatus::SignedIn);
        (login, store)
    }
}

fn create_source(login: &Login) -> HttpConnectionTokenSource {
    login.connection_token_source(RuntimeId::parse(RUNTIME_ID).unwrap())
}

#[tokio::test]
async fn refreshes_with_the_new_refresh_token_each_time() {
    let sam = FakeSam::start().await;
    let (login, store) = sam.open_login().await;
    let source = create_source(&login);

    let grant = source.request_connection_token().await.unwrap();
    assert_eq!(grant.token.as_str(), "connection-token");
    assert_eq!(store.get().as_deref(), Some("refresh-1"));

    // SAM does not accept the access token any more, for example after its
    // expiry
    sam.state().access_token = "expired".to_owned();
    source.request_connection_token().await.unwrap();

    assert_eq!(sam.state().used_refresh_tokens, ["refresh-0", "refresh-1"]);
    assert!(!sam.state().is_grant_revoked);
    assert_eq!(store.get().as_deref(), Some("refresh-2"));

    let identity = login.state().borrow().identity.clone().unwrap();
    assert_eq!(identity.citizen_id.as_str(), FIRST_CITIZEN_ID);
}

#[tokio::test]
async fn refreshes_once_for_parallel_requests() {
    let sam = FakeSam::start().await;
    let (login, _store) = sam.open_login().await;
    let source = create_source(&login);

    let (first, second) = tokio::join!(
        source.request_connection_token(),
        source.request_connection_token()
    );
    first.unwrap();
    second.unwrap();
    assert_eq!(sam.state().used_refresh_tokens, ["refresh-0"]);
}

#[tokio::test]
async fn keeps_the_refresh_token_of_a_cancelled_request() {
    let sam = FakeSam::start().await;
    let (login, store) = sam.open_login().await;
    let source = create_source(&login);
    sam.state().refresh_delay = Duration::from_millis(300);

    // Like the timeout of the token request of the channel
    tokio::time::timeout(Duration::from_millis(50), source.request_connection_token())
        .await
        .unwrap_err();
    tokio::time::timeout(WAIT_TIMEOUT, async {
        while store.get().as_deref() != Some("refresh-1") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    source.request_connection_token().await.unwrap();
    assert_eq!(sam.state().used_refresh_tokens, ["refresh-0"]);
}

#[tokio::test]
async fn ends_the_sign_in_when_sam_refuses_the_refresh_token() {
    let sam = FakeSam::start().await;
    let (login, store) = sam.open_login().await;
    let source = create_source(&login);
    sam.state().is_grant_revoked = true;

    assert_eq!(
        source.request_connection_token().await.unwrap_err(),
        ConnectionTokenError::SessionEnded
    );
    assert_eq!(login.state().borrow().status, LoginStatus::SessionEnded);
    assert_eq!(store.get(), None);
}

#[tokio::test]
async fn ends_the_sign_in_when_sam_refuses_a_new_access_token() {
    let sam = FakeSam::start().await;
    let (login, store) = sam.open_login().await;
    let source = create_source(&login);
    let refused = json!({ "error": "invalid_token" }).to_string();
    sam.answer_route_with(StatusCode::UNAUTHORIZED, &refused);
    sam.answer_route_with(StatusCode::UNAUTHORIZED, &refused);

    assert_eq!(
        source.request_connection_token().await.unwrap_err(),
        ConnectionTokenError::SessionEnded
    );
    assert_eq!(sam.state().used_refresh_tokens, ["refresh-0", "refresh-1"]);
    assert_eq!(sam.state().revoked_tokens, ["refresh-2"]);
    assert_eq!(login.state().borrow().status, LoginStatus::SessionEnded);
    assert_eq!(store.get(), None);
}

#[tokio::test]
async fn maps_the_answers_of_the_route() {
    let sam = FakeSam::start().await;
    let (login, _store) = sam.open_login().await;
    let source = create_source(&login);

    for (status, body, error) in [
        (
            StatusCode::FORBIDDEN,
            "{}",
            ConnectionTokenError::AccessDenied,
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "{}",
            ConnectionTokenError::Temporary,
        ),
        (
            StatusCode::BAD_REQUEST,
            "{}",
            ConnectionTokenError::Temporary,
        ),
        (
            StatusCode::OK,
            "{\"token\": \"\"}",
            ConnectionTokenError::Temporary,
        ),
    ] {
        sam.answer_route_with(status, body);
        assert_eq!(
            source.request_connection_token().await.unwrap_err(),
            error,
            "{status}"
        );
    }

    // Also without a relay service
    sam.state().relay_url = None;
    let identity = source.request_identity().await.unwrap();
    assert_eq!(identity.citizen_id.as_str(), FIRST_CITIZEN_ID);
}

#[tokio::test]
async fn refuses_a_token_of_a_different_citizen() {
    let sam = FakeSam::start().await;
    let (login, _store) = sam.open_login().await;
    let source = create_source(&login);
    source.request_connection_token().await.unwrap();

    sam.state().citizen_id = "citizen-2".to_owned();
    assert_eq!(
        source.request_connection_token().await.unwrap_err(),
        ConnectionTokenError::AccessDenied
    );
    let identity = login.state().borrow().identity.clone().unwrap();
    assert_eq!(identity.citizen_id.as_str(), "citizen-2");
}

/// Writes into the credential store of the operating system of the user, thus
/// only on request: `cargo test -p companion-core -- --ignored`
#[test]
#[ignore = "uses the credential store of the operating system"]
fn keeps_the_refresh_token_in_the_credential_store() {
    let address = SamAddress::parse("https://credential-store-test.example.com").unwrap();
    let store = CredentialStore::open(&address).unwrap();
    store.remove().unwrap();
    assert_eq!(store.load().unwrap(), None);

    store.save("refresh-1").unwrap();
    store.save("refresh-2").unwrap();
    assert_eq!(
        CredentialStore::open(&address).unwrap().load().unwrap(),
        Some("refresh-2".to_owned())
    );

    store.remove().unwrap();
    assert_eq!(store.load().unwrap(), None);
}

/// The browser follows the consent page of SAM to the redirect of the
/// program. The program exchanges the code with its code verifier, and the
/// log-out revokes the sign-in.
#[tokio::test]
async fn signs_in_through_the_browser_and_revokes_the_sign_in_at_the_log_out() {
    let sam = FakeSam::start().await;
    let store = Arc::new(MemoryStore::default());
    let login = Login::open_with_store(
        sam.address.clone(),
        LoginDefinitions::load().unwrap(),
        Some(Arc::clone(&store) as Arc<dyn RefreshTokenStore>),
    )
    .await;
    assert_eq!(login.state().borrow().status, LoginStatus::SignedOut);

    let pending = login.start_log_in().await.unwrap();
    let authorize_url = pending.authorize_url().to_owned();
    let finished = tokio::spawn(pending.finish());
    let http = crate::http::HttpClient::default();
    let browser = http.get().await.unwrap().clone();
    let consent = browser.get(authorize_url).send().await.unwrap();
    assert_eq!(consent.status(), reqwest::StatusCode::FOUND);
    let redirect = consent.headers()[LOCATION].to_str().unwrap().to_owned();
    let (redirect_uri, _) = redirect.split_once('?').unwrap();
    assert!(redirect_uri.starts_with("http://127.0.0.1:"));
    assert!(redirect_uri.ends_with("/callback"));

    // Only the redirect of this login ends it
    let other_page = browser
        .get(redirect_uri.replace("/callback", "/favicon.ico"))
        .send()
        .await
        .unwrap();
    assert_eq!(other_page.status(), reqwest::StatusCode::NOT_FOUND);
    let old_link = browser
        .get(format!("{redirect_uri}?code=old&state=old&iss={ISSUER}"))
        .send()
        .await
        .unwrap();
    assert_eq!(old_link.status(), reqwest::StatusCode::BAD_REQUEST);

    let page = browser.get(&redirect).send().await.unwrap();
    assert_eq!(page.status(), reqwest::StatusCode::OK);
    assert!(page.text().await.unwrap().contains("Anmeldung erfolgreich"));
    tokio::time::timeout(WAIT_TIMEOUT, finished)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(login.state().borrow().status, LoginStatus::SignedIn);
    assert_eq!(store.get().as_deref(), Some("refresh-1"));

    // With the access token of the exchange
    let source = create_source(&login);
    source.request_connection_token().await.unwrap();
    assert!(sam.state().used_refresh_tokens.is_empty());

    login.log_out().await.unwrap();
    assert_eq!(sam.state().revoked_tokens, ["refresh-1"]);
    assert_eq!(store.get(), None);
    let state = login.state().borrow().clone();
    assert_eq!(state.status, LoginStatus::SignedOut);
    assert_eq!(state.identity, None);
    assert_eq!(
        source.request_connection_token().await.unwrap_err(),
        ConnectionTokenError::SessionEnded
    );
}

/// The program starts no login, thus it sends no code and no token
#[tokio::test]
async fn refuses_addresses_that_the_configuration_does_not_permit() {
    type Change = fn(&mut FakeSamState);
    let changes: [(&str, Change); 5] = [
        ("an issuer with http", |state| {
            state.configuration["issuer"] = json!("http://auth.example.com");
        }),
        ("a connection token URL with http", |state| {
            state.configuration["connection_token_url"] =
                json!("http://api.example.com/connection-token");
        }),
        ("metadata of a different issuer", |state| {
            state.metadata["issuer"] = json!("https://auth.example.com");
        }),
        ("an endpoint on a different origin", |state| {
            state.metadata["token_endpoint"] = state.configuration["connection_token_url"].clone();
        }),
        ("an authentication service without S256", |state| {
            state.metadata["code_challenge_methods_supported"] = json!(["plain"]);
        }),
    ];

    for (description, change) in changes {
        let sam = FakeSam::start().await;
        change(&mut sam.state());
        let login = Login::open_with_store(
            sam.address.clone(),
            LoginDefinitions::load().unwrap(),
            Some(Arc::new(MemoryStore::default())),
        )
        .await;
        assert_eq!(
            login.start_log_in().await.err(),
            Some(LoginError::Request(SamRequestError::AnswerNotValid)),
            "{description}"
        );
    }
}

#[derive(Deserialize)]
struct TokenAnswerCases {
    cases: Vec<TokenAnswerCase>,
}

#[derive(Deserialize)]
struct TokenAnswerCase {
    description: String,
    answer: Value,
}

/// The answers of the route in the shared test data of SAM
#[tokio::test]
async fn reads_each_shared_answer_of_the_route() {
    let cases: TokenAnswerCases = serde_json::from_str(include_str!(
        "../../../../shared/fixtures/connection-token-answers/cases.json"
    ))
    .unwrap();
    assert!(!cases.cases.is_empty());

    for case in cases.cases {
        // A new sign-in for each case: the source accepts only the citizen of
        // its first answer
        let sam = FakeSam::start().await;
        let (login, _store) = sam.open_login().await;
        let source = create_source(&login);
        let answer = &case.answer;
        sam.answer_route_with(StatusCode::OK, &answer.to_string());

        let result = source.request_connection_token().await;
        match answer["relay_url"].as_str() {
            Some(relay_url) => {
                let grant = result.unwrap();
                assert_eq!(
                    grant.token.as_str(),
                    answer["token"],
                    "{}",
                    case.description
                );
                assert_eq!(
                    grant.relay_url,
                    RelayUrl::parse(relay_url).unwrap(),
                    "{}",
                    case.description
                );
            }
            None => assert_eq!(
                result.unwrap_err(),
                ConnectionTokenError::NoRelay,
                "{}",
                case.description
            ),
        }
        let identity = login.state().borrow().identity.clone().unwrap();
        assert_eq!(
            identity.citizen_id.as_str(),
            answer["citizen_id"],
            "{}",
            case.description
        );
    }
}
