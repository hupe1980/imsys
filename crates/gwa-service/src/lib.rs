//! The HTTP shell of a GWA desk: RFC 9457 problem details, the request guard
//! (loopback, Host, budget, timeout), strict security headers, the workforce
//! sign-in routes and the built desk's files; with `mcp`, the desk's reads as
//! MCP tools, and with `oauth`, platform tokens (RFC 9068, RFC 9728).
//!
//! `gwad`, the reference administrator, serves its API, MCP tools and desk through it. Bring your own
//! [`Router`] for the API; the shell answers every refusal as problem details.
//!
//! ```no_run
//! use axum::{Router, routing::get};
//! use gwa_service::{Desk, problem};
//!
//! # async fn run() -> std::io::Result<()> {
//! let api = Router::new().route("/v1/hello", get(|| async {
//!     problem(axum::http::StatusCode::IM_A_TEAPOT, "Ask a person.")
//! }));
//! let desk = Desk::bind("127.0.0.1:0".parse().unwrap())?;
//! desk.serve(api, Router::new(), None, None).await
//! # }
//! ```
#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod files;
#[cfg(feature = "mcp")]
pub mod mcp;
#[cfg(feature = "oauth")]
pub mod oauth;

pub use files::DeskFiles;

use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use std::{
    fmt::Display,
    io,
    net::{SocketAddr, TcpListener},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Semaphore;

/// Concurrent requests the desk serves before answering 429.
const SLOTS: usize = 24;
/// A request that takes longer is answered 504; the client inspects state before retrying.
const TIMEOUT: Duration = Duration::from_secs(32);
/// Request bodies are small JSON documents.
const BODY_LIMIT: usize = 4096;

/// The desk's loopback listener. An operator's TLS proxy publishes it.
pub struct Desk {
    listener: TcpListener,
    address: SocketAddr,
}

/// The organization sign-in routes and the public HTTPS origin behind the proxy.
pub struct Workforce<'a> {
    /// The sign-in routes (`/auth/...`), mounted beside the API.
    pub routes: Router,
    /// The HTTPS origin employees open; requests must name its host.
    pub origin: &'a str,
}

#[derive(Clone)]
struct Guard {
    host: String,
    slots: Arc<Semaphore>,
}

impl Desk {
    /// Bind a loopback address; any other is refused, because the operator's
    /// TLS proxy is what publishes the desk. Port 0 picks a free port.
    pub fn bind(address: SocketAddr) -> io::Result<Self> {
        if !address.ip().is_loopback() {
            return Err(io::Error::other("the desk requires a loopback address"));
        }
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            address: listener.local_addr()?,
            listener,
        })
    }

    /// The bound address, with the port the system chose.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Serve the API under `/api`, `routes` beside it (such as `/mcp`), the
    /// sign-in routes, `/desk.json` and, when given, the desk's files. Without
    /// files the desk is API-only. Everything passes the same guard.
    pub async fn serve(
        self,
        api: Router,
        routes: Router,
        files: Option<DeskFiles>,
        workforce: Option<Workforce<'_>>,
    ) -> io::Result<()> {
        let extra = routes;
        let (host, url, routes, sign_in) = match workforce {
            Some(desk) => (
                desk.origin
                    .strip_prefix("https://")
                    .ok_or_else(|| io::Error::other("HTTPS desk origin required"))?
                    .to_owned(),
                format!("{}/", desk.origin),
                desk.routes,
                "organization",
            ),
            None => (
                self.address.to_string(),
                format!("http://{}/", self.address),
                Router::new(),
                "credential",
            ),
        };
        let guard = Guard {
            host,
            slots: Arc::new(Semaphore::new(SLOTS)),
        };
        let files = files.map(Arc::new);
        let app = Router::new()
            .merge(routes)
            .merge(extra)
            .route(
                "/desk.json",
                get(move || async move { Json(serde_json::json!({ "sign_in": sign_in })) }),
            )
            .nest("/api", api)
            .fallback(move |request: Request| desk_file(files.clone(), request))
            .layer(DefaultBodyLimit::max(BODY_LIMIT))
            .layer(middleware::from_fn(problems))
            .layer(middleware::from_fn_with_state(guard, protect))
            .layer(middleware::from_fn(security_headers));
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        println!("UI operator {url}");
        axum::serve(listener, app).await
    }
}

async fn desk_file(files: Option<Arc<DeskFiles>>, request: Request) -> Response {
    match files {
        Some(files) => files.answer(request.method(), request.uri().path()),
        None if request.uri().path() == "/" => problem(
            StatusCode::NOT_FOUND,
            "This desk serves the API only. Start it with --desk DIR to serve the desk.",
        )
        .into_response(),
        None => problem(StatusCode::NOT_FOUND, "No such page.").into_response(),
    }
}

async fn protect(State(guard): State<Guard>, req: Request<Body>, next: Next) -> Response {
    if req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        != Some(&guard.host)
    {
        return problem(StatusCode::FORBIDDEN, "Use the desk's own address.").into_response();
    }
    let Ok(_permit) = guard.slots.try_acquire() else {
        return problem(
            StatusCode::TOO_MANY_REQUESTS,
            "The desk is busy. Retry shortly.",
        )
        .retry_after(1)
        .into_response();
    };
    match tokio::time::timeout(TIMEOUT, next.run(req)).await {
        Ok(response) => response,
        Err(_) => problem(
            StatusCode::GATEWAY_TIMEOUT,
            "Request timed out. Inspect the current state before retrying.",
        )
        .into_response(),
    }
}

/// Answer every API error as problem details, including the framework's own
/// refusals (an unparsable path or query, malformed JSON, an oversized body, an
/// unknown route or method), so clients parse one error shape.
pub async fn problems(req: Request<Body>, next: Next) -> Response {
    if !req.uri().path().starts_with("/api/") {
        return next.run(req).await;
    }
    let response = next.run(req).await;
    let status = response.status();
    let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
    if !(status.is_client_error() || status.is_server_error())
        || content_type
            .as_ref()
            .is_some_and(|v| v.as_bytes().starts_with(b"application/problem+json"))
    {
        return response;
    }
    let (parts, body) = response.into_parts();
    // The framework explains a refused request in short plain text; keep that
    // as the detail. A server error's text could be internal, so it is replaced.
    let plain = status.is_client_error()
        && content_type.is_some_and(|v| v.as_bytes().starts_with(b"text/plain"));
    let text = match plain {
        true => axum::body::to_bytes(body, 512)
            .await
            .ok()
            .and_then(|b| String::from_utf8(b.to_vec()).ok())
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty()),
        false => None,
    };
    let detail = text.unwrap_or_else(|| match status {
        StatusCode::NOT_FOUND => "No such API resource.".to_owned(),
        StatusCode::METHOD_NOT_ALLOWED => "This resource does not accept that method.".to_owned(),
        _ => format!("{}.", status.canonical_reason().unwrap_or("Request failed")),
    });
    let mut answer = problem(status, detail).into_response();
    for name in [header::ALLOW, header::RETRY_AFTER] {
        if let Some(value) = parts.headers.get(&name) {
            answer.headers_mut().insert(name, value.clone());
        }
    }
    answer
}

async fn security_headers(req: Request<Body>, next: Next) -> Response {
    let mut response = next.run(req).await;
    let h = response.headers_mut();
    // Hashed desk assets set their own immutable caching; everything else,
    // including every API answer, is personal or session state.
    if !h.contains_key(header::CACHE_CONTROL) {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; font-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
        ),
    );
    response
}

/// An API error as RFC 9457 problem details (`application/problem+json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// The HTTP status, repeated in the body.
    pub status: StatusCode,
    /// One sentence for the person at the desk; clients decide by `status`.
    pub detail: String,
    retry_after: Option<u32>,
    location: Option<String>,
}

/// The error type of an API handler.
pub type ApiError = Problem;

impl Problem {
    /// Tell the client when to repeat the same request.
    #[must_use]
    pub fn retry_after(mut self, seconds: u32) -> Self {
        self.retry_after = Some(seconds);
        self
    }

    /// Point the client at the resource to inspect before deciding again.
    #[must_use]
    pub fn location(mut self, uri: impl Into<String>) -> Self {
        self.location = Some(uri.into());
        self
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let body = serde_json::json!({
            "type": "about:blank",
            "title": self.status.canonical_reason().unwrap_or("Error"),
            "status": self.status.as_u16(),
            "detail": self.detail,
        });
        let mut response = (
            self.status,
            [(header::CONTENT_TYPE, "application/problem+json")],
            body.to_string(),
        )
            .into_response();
        let headers = response.headers_mut();
        if let Some(seconds) = self.retry_after {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(seconds));
        }
        if let Some(uri) = self.location.and_then(|u| HeaderValue::try_from(u).ok()) {
            headers.insert(header::LOCATION, uri);
        }
        response
    }
}

/// A problem with this status and detail.
pub fn problem(status: StatusCode, detail: impl Display) -> Problem {
    Problem {
        status,
        detail: detail.to_string(),
        retry_after: None,
        location: None,
    }
}
/// `400 Bad Request` with the error as detail.
pub fn invalid(error: impl Display) -> Problem {
    problem(StatusCode::BAD_REQUEST, error)
}
/// `503 Service Unavailable`, for a dependency such as the database.
pub fn unavailable(error: impl Display) -> Problem {
    problem(StatusCode::SERVICE_UNAVAILABLE, error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn every_request_passes_the_host_check_and_the_slot_limit() {
        use tower::ServiceExt;
        let guarded = |slots| {
            Router::new()
                .route("/api/v1/orders", get(|| async { "ok" }))
                .layer(middleware::from_fn_with_state(
                    Guard {
                        host: "desk.test".into(),
                        slots: Arc::new(Semaphore::new(slots)),
                    },
                    protect,
                ))
        };
        let request = |host: &str| {
            Request::get("/api/v1/orders")
                .header(header::HOST, host)
                .header(header::AUTHORIZATION, "Bearer any.platform.token")
                .body(Body::empty())
                .unwrap()
        };
        let ok = guarded(1).oneshot(request("desk.test")).await.unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let elsewhere = guarded(1).oneshot(request("evil.test")).await.unwrap();
        assert_eq!(elsewhere.status(), StatusCode::FORBIDDEN);
        // Every slot taken: the request is refused before any authentication runs.
        let busy = guarded(0).oneshot(request("desk.test")).await.unwrap();
        assert_eq!(busy.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(busy.headers()[header::RETRY_AFTER], "1");
    }

    #[tokio::test]
    async fn problems_are_rfc_9457_documents() {
        let response = problem(StatusCode::CONFLICT, "Refresh this read.")
            .retry_after(1)
            .location("/api/v1/orders/7")
            .into_response();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let headers = response.headers();
        assert_eq!(headers[header::CONTENT_TYPE], "application/problem+json");
        assert_eq!(headers[header::RETRY_AFTER], "1");
        assert_eq!(headers[header::LOCATION], "/api/v1/orders/7");
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"type": "about:blank", "title": "Conflict", "status": 409, "detail": "Refresh this read."})
        );
    }

    #[tokio::test]
    async fn framework_refusals_become_problems() {
        use tower::ServiceExt;
        let api = Router::new()
            .route(
                "/api/items/{id}",
                get(|axum::extract::Path(_): axum::extract::Path<i64>| async { "ok" }),
            )
            .route("/page", get(|| async { (StatusCode::NOT_FOUND, "plain") }))
            .layer(middleware::from_fn(problems));
        for (method, uri, status, detail) in [
            ("GET", "/api/items/x", StatusCode::BAD_REQUEST, None),
            (
                "GET",
                "/api/nothing",
                StatusCode::NOT_FOUND,
                Some("No such API resource."),
            ),
            ("POST", "/api/items/1", StatusCode::METHOD_NOT_ALLOWED, None),
        ] {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .body(Body::empty())
                .unwrap();
            let response = api.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status, "{uri}");
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "application/problem+json"
            );
            if status == StatusCode::METHOD_NOT_ALLOWED {
                assert_eq!(response.headers()[header::ALLOW], "GET,HEAD");
            }
            let body = axum::body::to_bytes(response.into_body(), 1024)
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["status"], status.as_u16());
            if let Some(detail) = detail {
                assert_eq!(body["detail"], detail);
            } else {
                assert!(!body["detail"].as_str().unwrap().is_empty());
            }
        }
        let page = Request::get("/page").body(Body::empty()).unwrap();
        let response = api.oneshot(page).await.unwrap();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
    }

    async fn post(address: SocketAddr, host: &str, path: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let head = format!(
            "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).await.unwrap();
        answer.lines().next().unwrap_or_default().to_owned()
    }

    /// SR-006 (037): extra routes exist only when given, and pass the same guard.
    #[tokio::test]
    async fn extra_routes_are_absent_unless_given_and_share_the_guard() {
        let without = Desk::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let bare = without.address();
        tokio::spawn(without.serve(Router::new(), Router::new(), None, None));
        let with = Desk::bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let served = with.address();
        let mcp = Router::new().route("/mcp", axum::routing::post(|| async { "ok" }));
        tokio::spawn(with.serve(Router::new(), mcp, None, None));

        assert!(
            post(bare, &bare.to_string(), "/mcp")
                .await
                .contains(" 404 ")
        );
        assert!(
            post(served, &served.to_string(), "/mcp")
                .await
                .contains(" 200 ")
        );
        assert!(post(served, "evil.example", "/mcp").await.contains(" 403 "));
    }
}
