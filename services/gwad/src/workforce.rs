//! Browser sessions for the gateway administrator's workforce desk.
mod destination;
mod provider;

use crate::{
    Result,
    store::{Store, identity::LoginAttempt},
};
use axum::{
    Form, Json, Router,
    extract::{
        Query, State,
        rejection::{FormRejection, QueryRejection},
    },
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use provider::Provider;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{env, path::Path, sync::Arc};
use subtle::ConstantTimeEq;

const SESSION: &str = "__Host-gwad-session";
const LOGIN: &str = "__Host-gwad-login";
const FAILED: &str = "/#sign-in-failed";
const DENIED: &str = "/#access-denied";

pub(crate) struct Workforce(Provider);

// Only these static diagnostics may reach the service log after a callback.
type SignInResult<T> = std::result::Result<T, &'static str>;

impl Workforce {
    pub(crate) async fn load() -> Result<Option<Arc<Self>>> {
        let config = env::var_os("GWAD_WORKFORCE_CONFIG");
        match env::var_os("GWAD_AUTH_MODE")
            .as_deref()
            .unwrap_or("local".as_ref())
            .to_str()
        {
            Some("local") if config.is_none() => Ok(None),
            Some("local") => {
                Err("select GWAD_AUTH_MODE=workforce to use GWAD_WORKFORCE_CONFIG".into())
            }
            Some("workforce") => {
                let path = config.ok_or("set GWAD_WORKFORCE_CONFIG for workforce sign-in")?;
                Ok(Some(Arc::new(Self(
                    Provider::load(Path::new(&path)).await?,
                ))))
            }
            _ => Err("GWAD_AUTH_MODE must be local or workforce".into()),
        }
    }
    pub(crate) fn origin(&self) -> &str {
        &self.0.origin
    }
    pub(crate) fn issuer(&self) -> &str {
        self.0.issuer.as_str()
    }

    pub(crate) fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/auth/login", post(login))
            .route("/auth/callback", get(callback))
            .route("/auth/logout", post(logout))
            .with_state(self.clone())
    }

    fn same_origin(&self, headers: &HeaderMap) -> bool {
        let mut origins = headers.get_all(header::ORIGIN).iter();
        origins.next().and_then(|v| v.to_str().ok()) == Some(self.origin())
            && origins.next().is_none()
    }

    pub(crate) fn allows_write(&self, headers: &HeaderMap, secret: &str) -> bool {
        let mut tokens = headers.get_all("x-csrf-token").iter();
        self.same_origin(headers)
            && tokens.next().is_some_and(|received| {
                bool::from(received.as_bytes().ct_eq(csrf(secret).as_bytes()))
            })
            && tokens.next().is_none()
    }
}

fn random_secret() -> Result<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "unable to initialize workforce session")?;
    Ok(hex(&bytes))
}

/// Lowercase hex, as digests and secrets are stored and compared.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

pub(crate) fn csrf(secret: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"gwad workforce CSRF v1\0");
    hash.update(secret.as_bytes());
    hex(&hash.finalize())
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut found = None;
    for line in headers.get_all(header::COOKIE) {
        for value in line.to_str().ok()?.split(';') {
            if let Some((key, value)) = value.trim().split_once('=')
                && key == name
            {
                if found.is_some()
                    || value.len() != 64
                    || !value.bytes().all(|b| b.is_ascii_hexdigit())
                {
                    return None;
                }
                found = Some(value);
            }
        }
    }
    found
}

pub(crate) fn session(headers: &HeaderMap) -> Option<&str> {
    cookie(headers, SESSION)
}

fn set_cookie(response: &mut Response, name: &str, value: &str, seconds: u32) {
    let value =
        format!("{name}={value}; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age={seconds}");
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&value).expect("fixed cookie attributes and hex secret"),
    );
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    return_to: Option<String>,
}

async fn login(
    State(auth): State<Arc<Workforce>>,
    headers: HeaderMap,
    form: std::result::Result<Form<Start>, FormRejection>,
) -> Response {
    if !auth.same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(Form(input)) = form else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(destination) = destination::parse(input.return_to.as_deref().unwrap_or("#orders"))
    else {
        return (StatusCode::BAD_REQUEST, "Choose a local desk view.").into_response();
    };
    let (url, state, nonce, verifier) = auth.0.authorize();
    let Ok(binding) = random_secret() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(mut store) = Store::open().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match store
        .save_login(
            &state,
            &binding,
            &LoginAttempt {
                nonce,
                verifier,
                destination,
            },
        )
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, "60")],
                "Try signing in again shortly.",
            )
                .into_response();
        }
        Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let mut response =
        if headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()) == Some("application/json") {
            Json(serde_json::json!({"authorization_url":url.as_str()})).into_response()
        } else {
            Redirect::to(url.as_str()).into_response()
        };
    set_cookie(&mut response, LOGIN, &binding, 300);
    response
}

#[derive(Deserialize)]
struct Callback {
    state: String,
    code: Option<String>,
    error: Option<String>,
    iss: Option<String>,
}

async fn callback(
    State(auth): State<Arc<Workforce>>,
    headers: HeaderMap,
    query: std::result::Result<Query<Callback>, QueryRejection>,
) -> Response {
    let failure = || Redirect::to(FAILED).into_response();
    let (Ok(Query(params)), Some(binding)) = (query, cookie(&headers, LOGIN)) else {
        return failure();
    };
    if params.state.is_empty() || params.state.len() > 256 {
        return failure();
    }
    let Ok(mut store) = Store::open().await else {
        return failure();
    };
    let Ok(Some(attempt)) = store.take_login(&params.state, binding).await else {
        return failure();
    };
    // Release the PostgreSQL session before calling the identity provider.
    drop(store);
    let mut response = match complete(&auth, params, attempt).await {
        Ok(Some((secret, destination))) => {
            let mut response = Redirect::to(&destination).into_response();
            set_cookie(&mut response, SESSION, &secret, 8 * 3600);
            response
        }
        Ok(None) => Redirect::to(DENIED).into_response(),
        Err(reason) => {
            eprintln!("gwad: workforce sign-in failed: {reason}");
            failure()
        }
    };
    set_cookie(&mut response, LOGIN, "", 0);
    response
}

async fn complete(
    auth: &Workforce,
    params: Callback,
    attempt: LoginAttempt,
) -> SignInResult<Option<(String, String)>> {
    let code = params
        .code
        .filter(|c| !c.is_empty() && c.len() <= 4096)
        .ok_or("missing code")?;
    if params.error.is_some() || params.iss.is_some_and(|iss| iss != auth.issuer()) {
        return Err("authorization response rejected");
    }
    let destination = destination::parse(&attempt.destination).ok_or("invalid desk destination")?;
    let subject = auth
        .0
        .exchange(code, attempt.nonce, attempt.verifier)
        .await?;
    let secret = random_secret().map_err(|_| "session initialization failed")?;
    let mut store = Store::open()
        .await
        .map_err(|_| "session store unavailable")?;
    Ok(store
        .issue_session(auth.issuer(), &subject, &secret)
        .await
        .map_err(|_| "session issuance failed")?
        .then(|| (secret, format!("/{destination}"))))
}

async fn logout(State(auth): State<Arc<Workforce>>, headers: HeaderMap) -> Response {
    let Some(secret) = session(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    if !auth.allows_write(&headers, secret) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(mut store) = Store::open().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if store.logout(secret).await.is_err() {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    set_cookie(&mut response, SESSION, "", 0);
    set_cookie(&mut response, LOGIN, "", 0);
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_cookies_are_rejected_and_csrf_is_bound_to_the_secret() {
        let a = random_secret().unwrap();
        let b = random_secret().unwrap();
        assert_ne!(csrf(&a), csrf(&b));
        let mut headers = HeaderMap::new();
        headers.append(header::COOKIE, format!("{SESSION}={a}").parse().unwrap());
        assert_eq!(session(&headers), Some(a.as_str()));
        headers.append(header::COOKIE, format!("{SESSION}={b}").parse().unwrap());
        assert!(session(&headers).is_none());
    }
}
