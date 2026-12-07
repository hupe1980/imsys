//! OAuth 2.0 for a GWA desk's machine clients, as a resource server: validate
//! RFC 9068 access tokens from the operator's identity providers, publish RFC
//! 9728 protected-resource metadata, and answer a `401` with an RFC 6750
//! challenge that leads an MCP client to the issuer.
//!
//! The desk validates and never issues: signature against the issuer's
//! published keys, `typ` `at+jwt`, issuer, audience, lifetime and a client id.
//! Which client may do what is the caller's business.
//!
//! The HTTPS helpers ([`https_client`], [`get_json`], [`load_keys`]) are the
//! ones an OpenID Connect sign-in uses too: no redirects, retries or proxy,
//! short timeouts, bounded bodies and an optional private trust anchor.
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::Response,
    routing::get,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use openidconnect::{
    HttpResponse, JsonWebKey, JsonWebKeyId, SignatureVerificationError,
    core::{CoreJsonWebKeySet, CoreJwsSigningAlgorithm},
};
pub use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::Arc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

/// Errors carry no token, claim or response body.
pub type Error = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Error>;

/// Where RFC 9728 metadata lives under a resource's origin.
pub const METADATA: &str = "/.well-known/oauth-protected-resource";
const MAX_TOKEN: usize = 8192;
const KEY_LIFETIME: Duration = Duration::from_secs(15 * 60);
const KEY_REFRESH_INTERVAL: Duration = Duration::from_secs(15);
/// Clock skew allowed between the desk and an issuer.
const LEEWAY: i64 = 60;

/// The HTTPS client for an identity provider: no redirects, retries or proxy,
/// short timeouts, and a configured private CA as its only trust anchor.
pub fn https_client(ca_file: Option<&Path>) -> Result<Client> {
    // One TLS backend for the whole process, the stack's aws-lc-rs; it
    // negotiates hybrid ML-KEM, which rustls deprecated ring for lacking.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut builder = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .connect_timeout(Duration::from_secs(3));
    if let Some(path) = ca_file {
        let ca = reqwest::Certificate::from_pem(&read_file(path, 65536)?)
            .map_err(|_| "invalid identity provider trust anchor")?;
        builder = builder.tls_certs_only([ca]);
    }
    builder
        .build()
        .map_err(|_| "cannot initialize identity provider HTTPS transport".into())
}

/// Read a regular configuration or credential file of at most `limit` bytes.
pub fn read_file(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut contents = Vec::new();
    let source = File::open(path).map_err(|_| "cannot open a configuration or credential file")?;
    if !source.metadata()?.is_file() {
        return Err("configuration and credentials need regular files".into());
    }
    source.take(limit as u64 + 1).read_to_end(&mut contents)?;
    if contents.len() > limit {
        return Err("configuration or credential file exceeds its size limit".into());
    }
    Ok(contents)
}

/// An absolute HTTPS URL without userinfo or fragment.
pub fn https_url(value: &str) -> Result<Url> {
    let url = Url::parse(value).map_err(|_| "invalid HTTPS URL")?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || value.chars().any(char::is_control)
        || value.contains('\\')
    {
        return Err("expected an absolute HTTPS URL without userinfo or fragment".into());
    }
    Ok(url)
}

/// A successful response, its body read up to `limit` bytes, chunked or not.
pub async fn bounded(mut response: reqwest::Response, limit: usize) -> io::Result<HttpResponse> {
    if !response.status().is_success() {
        return Err(io::Error::other("identity provider refused request"));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| io::Error::other("identity provider read failed"))?
    {
        if chunk.len() > limit - body.len() {
            return Err(io::Error::other("identity provider response too large"));
        }
        body.extend_from_slice(&chunk);
    }
    let mut out = HttpResponse::new(body);
    *out.status_mut() = response.status();
    *out.headers_mut() = response.headers().clone();
    Ok(out)
}

/// `GET` a JSON document of at most 64 KiB.
pub async fn get_json<T: serde::de::DeserializeOwned>(http: &Client, url: Url) -> Result<T> {
    let response = http
        .get(url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|_| "identity provider HTTPS request failed")?;
    let response = bounded(response, 65536).await?;
    serde_json::from_slice(response.body())
        .map_err(|_| "invalid identity provider metadata or keys".into())
}

/// An issuer's key set: 1 to 32 keys.
pub async fn load_keys(http: &Client, url: &Url) -> Result<CoreJsonWebKeySet> {
    let set: CoreJsonWebKeySet = get_json(http, url.clone()).await?;
    if !(1..=32).contains(&set.keys().len()) {
        return Err("expected 1–32 provider verification keys".into());
    }
    Ok(set)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    issuers: Vec<IssuerConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IssuerConfig {
    issuer: String,
    ca_file: Option<String>,
}

struct Keys {
    set: CoreJsonWebKeySet,
    loaded: Instant,
    last_refresh: Option<Instant>,
}

struct Issuer {
    issuer: String,
    http: Client,
    jwks_uri: Url,
    keys: Mutex<Keys>,
}

/// The configured issuers and the audiences a token must name.
pub struct AccessTokens {
    issuers: Vec<Issuer>,
    resource: String,
}

/// A validated token's client.
#[derive(Debug, PartialEq, Eq)]
pub struct Verified {
    /// The issuer, exactly as configured.
    pub issuer: String,
    /// `client_id`, or `azp` when the issuer names the client there.
    pub client_id: String,
    /// `exp`, Unix seconds.
    pub expires: i64,
}

/// Why a token was refused, for the metrics and the `WWW-Authenticate` error.
/// Never carries the token or a claim value.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not a compact JWS of at most 8 KiB with JSON header and claims.
    Malformed,
    /// `iss` names no configured issuer.
    UnknownIssuer,
    /// Another algorithm, a `crit` header, or a signature no key verifies.
    Signature,
    /// The type, audience, lifetime or client id does not fit.
    Claims,
    /// The issuer's keys are stale and cannot be refreshed now; retry.
    KeysUnavailable,
}

#[derive(Deserialize)]
struct Header {
    alg: CoreJwsSigningAlgorithm,
    kid: Option<String>,
    typ: Option<String>,
    crit: Option<Value>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Audience {
    One(String),
    Many(Vec<String>),
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    aud: Audience,
    exp: i64,
    iat: i64,
    nbf: Option<i64>,
    client_id: Option<String>,
    azp: Option<String>,
}

fn part<T: serde::de::DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(text).ok()?).ok()
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl AccessTokens {
    /// Load the issuers a JSON file names, `{"issuers": [{"issuer": URL,
    /// "ca_file": PATH?}]}`, one to four, and fetch their keys. `resource` is
    /// the desk's origin, the audience a token names (or `resource/mcp`).
    pub async fn load(path: &Path, resource: String) -> Result<Self> {
        let config: Config = serde_json::from_slice(&read_file(path, 16384)?)
            .map_err(|_| "invalid accounts configuration JSON")?;
        if !(1..=4).contains(&config.issuers.len()) {
            return Err("configure one to four token issuers".into());
        }
        let root = path.parent().unwrap_or_else(|| Path::new("."));
        let mut issuers = Vec::new();
        for entry in config.issuers {
            let url = https_url(&entry.issuer)?;
            if url.query().is_some() || entry.issuer.len() > 2048 {
                return Err("invalid token issuer".into());
            }
            let http = https_client(entry.ca_file.map(|ca| root.join(ca)).as_deref())?;
            let jwks_uri = discover(&http, &entry.issuer).await?;
            let set = load_keys(&http, &jwks_uri).await?;
            issuers.push(Issuer {
                issuer: entry.issuer,
                http,
                jwks_uri,
                keys: Mutex::new(Keys {
                    set,
                    loaded: Instant::now(),
                    last_refresh: None,
                }),
            });
        }
        Ok(Self { issuers, resource })
    }

    /// The desk's resource identifier (RFC 8707, RFC 9728).
    pub fn resource(&self) -> &str {
        &self.resource
    }

    /// The configured issuers, for RFC 9728 metadata.
    pub fn issuers(&self) -> impl Iterator<Item = &str> {
        self.issuers.iter().map(|i| i.issuer.as_str())
    }

    /// Validate a bearer token. An unknown key ID or stale keys refresh the
    /// issuer's key set, at most every 15 s, so a rotation is picked up.
    pub async fn verify(&self, token: &str) -> std::result::Result<Verified, Refused> {
        let (signing_input, signature) = token.rsplit_once('.').ok_or(Refused::Malformed)?;
        let (header, claims) = signing_input.split_once('.').ok_or(Refused::Malformed)?;
        if token.len() > MAX_TOKEN || claims.contains('.') {
            return Err(Refused::Malformed);
        }
        let header: Header = part(header).ok_or(Refused::Malformed)?;
        let claims: Claims = part(claims).ok_or(Refused::Malformed)?;
        let signature = URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| Refused::Malformed)?;
        let issuer = self
            .issuers
            .iter()
            .find(|i| i.issuer == claims.iss)
            .ok_or(Refused::UnknownIssuer)?;
        let mut keys = issuer.keys.lock().await;
        let fresh = keys.loaded.elapsed() < KEY_LIFETIME;
        let mut outcome = if fresh {
            verify_signature(&header, signing_input, &signature, &keys.set)
        } else {
            Err(Refused::KeysUnavailable)
        };
        if outcome == Err(Refused::KeysUnavailable) {
            if keys
                .last_refresh
                .is_none_or(|t| t.elapsed() >= KEY_REFRESH_INTERVAL)
            {
                // Stale keys, or an unknown key ID from the issuer's rotation:
                // refresh, at most every 15 s. Unreachable keys stay unavailable.
                keys.last_refresh = Some(Instant::now());
                if let Ok(set) = load_keys(&issuer.http, &issuer.jwks_uri).await {
                    keys.set = set;
                    keys.loaded = Instant::now();
                    outcome = verify_signature(&header, signing_input, &signature, &keys.set)
                        .map_err(|e| match e {
                            Refused::KeysUnavailable => Refused::Signature,
                            other => other,
                        });
                }
            } else if fresh {
                outcome = Err(Refused::Signature);
            }
        }
        drop(keys);
        outcome?;
        self.check(&header, claims, now())
    }

    fn check(
        &self,
        header: &Header,
        claims: Claims,
        now: i64,
    ) -> std::result::Result<Verified, Refused> {
        // RFC 9068 §4: the type keeps ID tokens and other JWTs from passing as access tokens.
        let typ = header
            .typ
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let audiences = match claims.aud {
            Audience::One(one) => vec![one],
            Audience::Many(many) => many,
        };
        let mcp = format!("{}/mcp", self.resource);
        let client_id = claims.client_id.or(claims.azp).unwrap_or_default();
        if !matches!(typ.as_str(), "at+jwt" | "application/at+jwt")
            || !audiences.iter().any(|a| *a == self.resource || *a == mcp)
            || claims.exp <= now
            || claims.iat > now + LEEWAY
            || claims.nbf.is_some_and(|nbf| nbf > now + LEEWAY)
            || client_id.is_empty()
            || client_id.len() > 256
        {
            return Err(Refused::Claims);
        }
        Ok(Verified {
            issuer: claims.iss,
            client_id,
            expires: claims.exp,
        })
    }
}

/// Only asymmetric signatures an operator's identity provider uses.
fn verify_signature(
    header: &Header,
    signing_input: &str,
    signature: &[u8],
    keys: &CoreJsonWebKeySet,
) -> std::result::Result<(), Refused> {
    use CoreJwsSigningAlgorithm::{EcdsaP256Sha256, RsaSsaPkcs1V15Sha256, RsaSsaPssSha256};
    if !matches!(
        header.alg,
        RsaSsaPkcs1V15Sha256 | RsaSsaPssSha256 | EcdsaP256Sha256
    ) || header.crit.is_some()
    {
        return Err(Refused::Signature);
    }
    let kid = header.kid.clone().map(JsonWebKeyId::new);
    let mut candidates = keys
        .keys()
        .iter()
        .filter(|key| kid.is_none() || key.key_id() == kid.as_ref())
        .peekable();
    if candidates.peek().is_none() {
        return Err(Refused::KeysUnavailable);
    }
    for key in candidates {
        match key.verify_signature(&header.alg, signing_input.as_bytes(), signature) {
            Ok(()) => return Ok(()),
            Err(SignatureVerificationError::InvalidKey(_)) => {}
            Err(_) => return Err(Refused::Signature),
        }
    }
    Err(Refused::Signature)
}

/// The issuer's key set URL, from RFC 8414 or OpenID Connect discovery.
async fn discover(http: &Client, issuer: &str) -> Result<Url> {
    #[derive(Deserialize)]
    struct Metadata {
        issuer: String,
        jwks_uri: String,
    }
    let url = https_url(issuer)?;
    let oauth = format!(
        "{}/.well-known/oauth-authorization-server{}",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    );
    let oidc = format!(
        "{}/.well-known/openid-configuration",
        issuer.trim_end_matches('/')
    );
    for candidate in [oauth, oidc] {
        if let Ok(metadata) = get_json::<Metadata>(http, https_url(&candidate)?).await {
            if metadata.issuer != issuer {
                return Err("token issuer metadata names another issuer".into());
            }
            return https_url(&metadata.jwks_uri);
        }
    }
    Err("cannot discover the token issuer's keys".into())
}

/// The RFC 6750 challenge for a `401` on `path` of `resource` (`""` for the
/// API itself), naming its RFC 9728 metadata.
pub fn bearer_challenge(resource: &str, path: &str) -> String {
    format!("Bearer resource_metadata=\"{resource}{METADATA}{path}\"")
}

/// Middleware: add `WWW-Authenticate` to a `401` (RFC 6750 §3), with
/// `error="invalid_token"` when a credential was presented. The state is the
/// scheme to announce, such as [`bearer_challenge`]'s, or `None` for none.
pub async fn challenge(
    State(scheme): State<Option<Arc<str>>>,
    request: Request,
    next: Next,
) -> Response {
    let presented = request.headers().contains_key(header::AUTHORIZATION);
    let mut response = next.run(request).await;
    if let (StatusCode::UNAUTHORIZED, Some(scheme)) = (response.status(), scheme) {
        let value = match (presented, scheme.contains(' ')) {
            (false, _) => scheme.to_string(),
            (true, true) => format!("{scheme}, error=\"invalid_token\""),
            (true, false) => format!("{scheme} error=\"invalid_token\""),
        };
        if let Ok(value) = HeaderValue::try_from(value) {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, value);
        }
    }
    response
}

/// What RFC 9728 metadata says beside the resource and its issuers.
pub struct ResourceDescription<'a> {
    /// A human-readable name, such as `imsys GWA desk`.
    pub name: &'a str,
    /// Where a developer reads how to use the resource.
    pub documentation: &'a str,
}

/// RFC 9728 metadata for the API at `resource` and for `resource/mcp`, where an
/// MCP client learns which identity providers issue tokens for it.
pub fn protected_resource<'a>(
    resource: &str,
    issuers: impl IntoIterator<Item = &'a str>,
    description: ResourceDescription<'_>,
) -> Router {
    let issuers: Vec<&str> = issuers.into_iter().collect();
    let document = |resource: String| {
        let body = json!({
            "resource": resource,
            "authorization_servers": issuers,
            "bearer_methods_supported": ["header"],
            "resource_name": description.name,
            "resource_documentation": description.documentation,
        });
        get(move || async move { Json(body) })
    };
    Router::new()
        .route(METADATA, document(resource.to_owned()))
        .route(
            &format!("{METADATA}/mcp"),
            document(format!("{resource}/mcp")),
        )
}

#[cfg(test)]
mod tests;
