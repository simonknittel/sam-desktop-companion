//! The loopback listener for the redirect of the browser (RFC 8252 section
//! 7.3): only on the IPv4 loopback address of the redirect URI, on a random
//! port

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderValue, REFERRER_POLICY,
    X_CONTENT_TYPE_OPTIONS,
};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot};

use super::definitions::LoopbackRedirectUri;
use super::redirect::{AuthorizationCode, AuthorizationError, RedirectCheck, check_redirect};

const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// For one connection of the browser: the read of the request, then the wait
/// for the exchange of the code and the save of the refresh token (the
/// timeouts of the HTTP client and of the credential store)
const CONNECTION_TIMEOUT: Duration = Duration::from_secs(60);

/// The browser also sends the cookies of `127.0.0.1` of other programs
const MAXIMUM_REQUEST_BYTES: usize = 64 * 1024;

/// Each local program can connect to the port. A browser opens up to 6
/// connections to one host. The listener closes each connection above the
/// limit at once.
pub(super) const MAXIMUM_CONNECTIONS: usize = 16;

/// After an error of `accept()`, for example with too many open files
const ACCEPT_ERROR_DELAY: Duration = Duration::from_millis(100);

const SIGNED_IN_TEXT: &str = "Anmeldung abgeschlossen. Du kannst dieses Fenster schließen.";
const NOT_SIGNED_IN_TEXT: &str = "Die Anmeldung ist fehlgeschlagen. Du kannst dieses Fenster schließen und die Anmeldung im SAM Desktop Companion erneut starten.";
const NOT_FOUND_TEXT: &str = "Diese Seite gibt es nicht.";

/// The texts are constants without HTML characters
fn create_page(status: StatusCode, text: &str) -> Response<Full<Bytes>> {
    let html = format!(
        "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\"><title>SAM Desktop Companion</title></head><body><p>{text}</p></body></html>"
    );
    let mut response = Response::new(Full::new(Bytes::from(html)));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'"),
    );
    response
}

struct ExpectedRedirect {
    path: String,
    state: String,
    issuer: String,
}

struct Redirect {
    result: Result<AuthorizationCode, AuthorizationError>,
    answer: oneshot::Sender<bool>,
}

/// The page for the browser after the exchange of the code. A drop shows the
/// page of a failed login.
pub(crate) struct BrowserAnswer {
    answer: oneshot::Sender<bool>,
}

impl BrowserAnswer {
    pub fn send(self, is_signed_in: bool) {
        let _ = self.answer.send(is_signed_in);
    }
}

async fn answer_request(
    request: Request<Incoming>,
    expected: &ExpectedRedirect,
    redirects: &mpsc::Sender<Redirect>,
) -> Response<Full<Bytes>> {
    if request.method() != Method::GET || request.uri().path() != expected.path {
        return create_page(StatusCode::NOT_FOUND, NOT_FOUND_TEXT);
    }

    let query = request.uri().query().unwrap_or_default();
    let RedirectCheck::Finished(result) = check_redirect(query, &expected.state, &expected.issuer)
    else {
        return create_page(StatusCode::BAD_REQUEST, NOT_SIGNED_IN_TEXT);
    };

    // Only the first redirect of this login reaches the login: the listener
    // stops after it
    let (answer, is_signed_in) = oneshot::channel();
    if redirects.try_send(Redirect { result, answer }).is_err() {
        return create_page(StatusCode::BAD_REQUEST, NOT_SIGNED_IN_TEXT);
    }
    match is_signed_in.await {
        Ok(true) => create_page(StatusCode::OK, SIGNED_IN_TEXT),
        Ok(false) | Err(_) => create_page(StatusCode::OK, NOT_SIGNED_IN_TEXT),
    }
}

async fn serve_connection(
    stream: TcpStream,
    expected: Arc<ExpectedRedirect>,
    redirects: mpsc::Sender<Redirect>,
) {
    let service = service_fn(move |request| {
        let expected = Arc::clone(&expected);
        let redirects = redirects.clone();
        async move { Ok::<_, Infallible>(answer_request(request, &expected, &redirects).await) }
    });

    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_READ_TIMEOUT)
        .keep_alive(false)
        .max_buf_size(MAXIMUM_REQUEST_BYTES);
    let connection = builder.serve_connection(TokioIo::new(stream), service);
    let _ = tokio::time::timeout(CONNECTION_TIMEOUT, connection).await;
}

pub(crate) struct LoopbackListener {
    listener: TcpListener,
    redirect_uri: String,
    path: String,
}

impl LoopbackListener {
    pub async fn bind(redirect_uri: &LoopbackRedirectUri) -> io::Result<Self> {
        let listener = TcpListener::bind(SocketAddr::from((redirect_uri.address, 0))).await?;
        Ok(Self {
            redirect_uri: redirect_uri.with_port(listener.local_addr()?.port()),
            path: redirect_uri.path().to_owned(),
            listener,
        })
    }

    /// With the port. The exchange of the code must send the same text.
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Answers the requests of the browser until the redirect of this login.
    /// The caller bounds the time. The drop of the listener stops it.
    pub async fn wait_for_redirect(
        self,
        expected_state: String,
        issuer: String,
    ) -> (Result<AuthorizationCode, AuthorizationError>, BrowserAnswer) {
        let expected = Arc::new(ExpectedRedirect {
            path: self.path,
            state: expected_state,
            issuer,
        });
        let (sender, mut receiver) = mpsc::channel::<Redirect>(1);
        let connection_permits = Arc::new(Semaphore::new(MAXIMUM_CONNECTIONS));
        loop {
            tokio::select! {
                Some(redirect) = receiver.recv() => {
                    return (redirect.result, BrowserAnswer { answer: redirect.answer });
                }
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => {
                        // The drop of the stream closes a connection above the limit
                        if let Ok(permit) = Arc::clone(&connection_permits).try_acquire_owned() {
                            let connection =
                                serve_connection(stream, Arc::clone(&expected), sender.clone());
                            tokio::spawn(async move {
                                connection.await;
                                drop(permit);
                            });
                        }
                    }
                    Err(_) => tokio::time::sleep(ACCEPT_ERROR_DELAY).await,
                },
            }
        }
    }
}
