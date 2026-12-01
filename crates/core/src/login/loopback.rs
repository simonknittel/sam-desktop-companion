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

#[derive(Clone, Copy)]
enum PageTone {
    Success,
    Error,
}

impl PageTone {
    /// The class of the heading in `PAGE_STYLE`
    fn class(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
        }
    }

    /// The icons of the notes of the program: a check in a circle, and an
    /// exclamation mark in a circle
    fn icon(self) -> &'static str {
        match self {
            Self::Success => {
                "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"m9 12 2 2 4-4\"/></svg>"
            }
            Self::Error => {
                "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"><circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"M12 8v4M12 16h.01\"/></svg>"
            }
        }
    }
}

/// The heading and the text of a page for the browser
struct Page {
    heading: &'static str,
    text: &'static str,
    tone: PageTone,
}

const SIGNED_IN_PAGE: Page = Page {
    heading: "Anmeldung erfolgreich",
    text: "Du kannst dieses Fenster schließen und zum SAM Desktop Companion zurückkehren.",
    tone: PageTone::Success,
};
const NOT_SIGNED_IN_PAGE: Page = Page {
    heading: "Anmeldung fehlgeschlagen",
    text: "Du kannst dieses Fenster schließen und die Anmeldung im SAM Desktop Companion erneut starten.",
    tone: PageTone::Error,
};
const NOT_FOUND_PAGE: Page = Page {
    heading: "Nicht gefunden",
    text: "Diese Seite gibt es nicht.",
    tone: PageTone::Error,
};

/// The look of the program (`crates/app/src/theme.rs`): the background of
/// the pages of SAM (a copy of `background-primary` in
/// `apps/app/src/styles/globals.css` of SAM: the grid of dots and the radial
/// gradient from the bottom center, over the full height of the page), the
/// text 95 % white, the muted text neutral-400, a heading in uppercase
/// monospace letters, and an icon in green-500 or in the red of SAM
/// (#b92222). All in the center of the page, without borders. Only fonts of
/// the system and no external resource: the page must work without a
/// network, and the Content Security Policy permits only these inline styles.
const PAGE_STYLE: &str = "\
:root{color-scheme:dark}\
body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:radial-gradient(hsla(0,0%,100%,.03) 1px,transparent 0),radial-gradient(circle farthest-side at bottom center,hsl(0 69% 10%/1),#000);background-size:15px 15px,100% 100%;color:#f2f2f2;font-family:system-ui,-apple-system,'Segoe UI',sans-serif;font-size:14px}\
main{box-sizing:border-box;width:min(32rem,calc(100% - 2rem));display:flex;flex-direction:column;align-items:center;gap:.75rem;text-align:center}\
.program,h1{margin:0;font-family:ui-monospace,'Cascadia Mono',Consolas,monospace;font-weight:700;text-transform:uppercase}\
.program{font-size:.75rem;color:#a3a3a3}\
h1{display:flex;align-items:center;gap:.5rem;font-size:1.25rem}\
h1 svg{flex:none;width:1.25em;height:1.25em;fill:none;stroke-width:2;stroke-linecap:round;stroke-linejoin:round}\
.success svg{stroke:#22c55e}\
.error svg{stroke:#b92222}\
p{margin:0;line-height:1.5;color:#a3a3a3}";

/// The texts are constants without HTML characters
fn create_page(status: StatusCode, page: &Page) -> Response<Full<Bytes>> {
    let html = format!(
        "<!doctype html><html lang=\"de\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>SAM Desktop Companion</title><style>{PAGE_STYLE}</style></head><body><main><p class=\"program\">SAM Desktop Companion</p><h1 class=\"{tone}\">{icon}{heading}</h1><p>{text}</p></main></body></html>",
        heading = page.heading,
        tone = page.tone.class(),
        icon = page.tone.icon(),
        text = page.text,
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
    // Only the inline styles of PAGE_STYLE: the page has no script and no
    // content of a request
    headers.insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'"),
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
        return create_page(StatusCode::NOT_FOUND, &NOT_FOUND_PAGE);
    }

    let query = request.uri().query().unwrap_or_default();
    let RedirectCheck::Finished(result) = check_redirect(query, &expected.state, &expected.issuer)
    else {
        return create_page(StatusCode::BAD_REQUEST, &NOT_SIGNED_IN_PAGE);
    };

    // Only the first redirect of this login reaches the login: the listener
    // stops after it
    let (answer, is_signed_in) = oneshot::channel();
    if redirects.try_send(Redirect { result, answer }).is_err() {
        return create_page(StatusCode::BAD_REQUEST, &NOT_SIGNED_IN_PAGE);
    }
    match is_signed_in.await {
        Ok(true) => create_page(StatusCode::OK, &SIGNED_IN_PAGE),
        Ok(false) | Err(_) => create_page(StatusCode::OK, &NOT_SIGNED_IN_PAGE),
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
