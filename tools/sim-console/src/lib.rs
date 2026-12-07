//! The simulators' browser shell: layout, styles and a loopback API transport
//! behind a per-start access link. Each simulator supplies its own page script
//! ([`Page`]) and API router. The GWA desk does not use it: it has its own kit
//! (`gwa-service`), so a meter or gateway simulator links no administrator code.
#![forbid(unsafe_code)]

use axum::{
    Router,
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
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

pub struct Console {
    listener: TcpListener,
    address: SocketAddr,
    token: String,
    page: Page,
}

/// A service's page: its role name and the ES module that renders it. The
/// module imports the shell's helpers from `./app.js` and exports `render`.
#[derive(Clone, Copy)]
pub struct Page {
    pub role: &'static str,
    pub script: &'static str,
}

#[derive(Clone)]
struct Access {
    host: String,
    bearer: String,
    slots: Arc<Semaphore>,
}

impl Console {
    pub fn bind(address: SocketAddr, page: Page) -> io::Result<Self> {
        if !address.ip().is_loopback() {
            return Err(io::Error::other("the console requires a loopback address"));
        }
        let mut secret = [0; 32];
        getrandom::fill(&mut secret)
            .map_err(|_| io::Error::other("could not create console key"))?;
        let token = secret.iter().map(|b| format!("{b:02x}")).collect();
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            address: listener.local_addr()?,
            listener,
            token,
            page,
        })
    }

    pub fn spawn(self, api: Router) -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        std::thread::Builder::new()
            .name("browser-console".into())
            .spawn(move || {
                if let Err(error) = runtime.block_on(self.serve(api)) {
                    eprintln!("console: {error}");
                }
            })?;
        Ok(())
    }

    pub async fn serve(self, api: Router) -> io::Result<()> {
        let access = Access {
            host: self.address.to_string(),
            bearer: format!("Bearer {}", self.token),
            slots: Arc::new(Semaphore::new(24)),
        };
        let page = include_str!("../web/index.html").replace("ROLE_ID", self.page.role);
        let script = self.page.script;
        let app = Router::new()
            .route("/", get(move || async { Html(page) }))
            .route(
                "/app.css",
                get(|| async { asset("text/css", include_str!("../web/app.css")) }),
            )
            .route(
                "/app.js",
                get(|| async { asset("text/javascript", include_str!("../web/app.js")) }),
            )
            .route(
                "/page.js",
                get(move || async move { asset("text/javascript", script) }),
            )
            .nest("/api", api)
            .layer(DefaultBodyLimit::max(4096))
            .layer(middleware::from_fn(problems))
            .layer(middleware::from_fn_with_state(access, protect))
            .layer(middleware::from_fn(security_headers));
        let listener = tokio::net::TcpListener::from_std(self.listener)?;
        println!(
            "UI {} http://{}/#access={}",
            self.page.role, self.address, self.token
        );
        axum::serve(listener, app).await
    }
}

fn asset(kind: &'static str, text: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, kind)], text)
}

async fn protect(State(access): State<Access>, req: Request<Body>, next: Next) -> Response {
    if req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        != Some(&access.host)
    {
        return problem(StatusCode::FORBIDDEN, "Use the console's own address.").into_response();
    }
    let api = req.uri().path().starts_with("/api/");
    if api
        && req
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            != Some(access.bearer.as_str())
    {
        return problem(
            StatusCode::UNAUTHORIZED,
            "Open the access link printed by the service.",
        )
        .into_response();
    }
    let Ok(_permit) = access.slots.try_acquire() else {
        return problem(
            StatusCode::TOO_MANY_REQUESTS,
            "Console is busy. Retry shortly.",
        )
        .retry_after(1)
        .into_response();
    };
    match tokio::time::timeout(Duration::from_secs(32), next.run(req)).await {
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
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(header::CONTENT_SECURITY_POLICY,HeaderValue::from_static("default-src 'self'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"));
    response
}

/// An API error as RFC 9457 problem details (`application/problem+json`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub status: StatusCode,
    pub detail: String,
    retry_after: Option<u32>,
    location: Option<String>,
}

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

pub fn problem(status: StatusCode, detail: impl Display) -> Problem {
    Problem {
        status,
        detail: detail.to_string(),
        retry_after: None,
        location: None,
    }
}
pub fn invalid(error: impl Display) -> Problem {
    problem(StatusCode::BAD_REQUEST, error)
}
pub fn unavailable(error: impl Display) -> Problem {
    problem(StatusCode::SERVICE_UNAVAILABLE, error)
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
