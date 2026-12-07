//! Confidential OIDC client. Only the verified subject crosses into the grant store.
use super::SignInResult;
use crate::Result;
use gwa_service::oauth::{
    bounded, get_json, https_client as client, https_url as https, load_keys, read_file as file,
};
use openidconnect::{
    AuthorizationCode, ClaimsVerificationError, ClientId, ClientSecret, CsrfToken, EndpointNotSet,
    EndpointSet, HttpRequest, HttpResponse, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, SignatureVerificationError, TokenResponse,
    core::{
        CoreAuthenticationFlow, CoreClient, CoreClientAuthMethod, CoreGenderClaim,
        CoreIdTokenVerifier, CoreJsonWebKeySet, CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm, CoreProviderMetadata, CoreResponseType,
    },
};
use reqwest::{Client, Url};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Mutex;

type ClientWithEndpoints =
    CoreClient<EndpointSet, EndpointNotSet, EndpointNotSet, EndpointNotSet, EndpointSet>;
#[derive(Clone, Debug, Deserialize, serde::Serialize)]
struct Validity {
    #[serde(skip_serializing_if = "Option::is_none")]
    nbf: Option<i64>,
}

impl openidconnect::AdditionalClaims for Validity {}

type WorkforceIdToken = openidconnect::IdToken<
    Validity,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;

const JWT_ALG: CoreJwsSigningAlgorithm = CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256;
const KEY_LIFETIME: Duration = Duration::from_secs(15 * 60);
const KEY_REFRESH_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    issuer: String,
    origin: String,
    client_id: String,
    client_secret_file: PathBuf,
    #[serde(default)]
    endpoint_origins: Vec<String>,
    ca_file: Option<PathBuf>,
}

fn origin(value: &str) -> Result<String> {
    let url = https(value)?;
    if url.path() != "/" || url.query().is_some() {
        return Err("expected a workforce origin without path or query".into());
    }
    Ok(url.origin().ascii_serialization())
}

struct Keys {
    set: CoreJsonWebKeySet,
    loaded: Instant,
    last_refresh: Option<Instant>,
}

struct TokenTransport(Client);

impl openidconnect::AsyncHttpClient<'_> for TokenTransport {
    type Error = io::Error;
    type Future = std::pin::Pin<Box<dyn Future<Output = io::Result<HttpResponse>> + Send>>;
    fn call(&self, request: HttpRequest) -> Self::Future {
        let http = self.0.clone();
        Box::pin(async move {
            let request = reqwest::Request::try_from(request)
                .map_err(|_| io::Error::other("token request invalid"))?;
            let response = http
                .execute(request)
                .await
                .map_err(|_| io::Error::other("token exchange failed"))?;
            bounded(response, 32768).await
        })
    }
}

pub(super) struct Provider {
    pub origin: String,
    pub issuer: IssuerUrl,
    client_id: ClientId,
    client: ClientWithEndpoints,
    http: Client,
    jwks_uri: Url,
    keys: Mutex<Keys>,
}

impl Provider {
    pub async fn load(path: &Path) -> Result<Self> {
        let config: Config = serde_json::from_slice(&file(path, 16384)?)
            .map_err(|_| "invalid workforce configuration JSON")?;
        let root = path.parent().unwrap_or_else(|| Path::new("."));
        let origin = origin(&config.origin)?;
        let issuer_url = https(&config.issuer)?;
        if issuer_url.query().is_some()
            || config.issuer.len() > 2048
            || config.client_id.is_empty()
            || config.client_id.len() > 256
            || config.client_id.chars().any(char::is_control)
            || config.endpoint_origins.len() > 8
        {
            return Err("invalid workforce issuer, client ID or endpoint allowlist".into());
        }
        let issuer =
            IssuerUrl::new(config.issuer.clone()).map_err(|_| "invalid workforce issuer")?;
        let mut allowed = BTreeSet::from([issuer_url.origin().ascii_serialization()]);
        for entry in &config.endpoint_origins {
            allowed.insert(self::origin(entry)?);
        }
        let secret = String::from_utf8(file(&root.join(config.client_secret_file), 4096)?)
            .map_err(|_| "invalid workforce client secret file")?;
        let secret = secret.trim_end_matches(['\r', '\n']);
        if secret.is_empty() || secret.chars().any(char::is_control) {
            return Err("invalid workforce client secret".into());
        }

        let http = client(config.ca_file.map(|path| root.join(path)).as_deref())?;
        let discovery = https(&format!(
            "{}/.well-known/openid-configuration",
            config.issuer.trim_end_matches('/')
        ))?;
        #[derive(Deserialize)]
        struct Discovery {
            #[serde(flatten)]
            provider: CoreProviderMetadata,
            code_challenge_methods_supported: Option<Vec<String>>,
        }
        let discovery: Discovery = get_json(&http, discovery).await?;
        if discovery
            .code_challenge_methods_supported
            .is_some_and(|methods| !methods.iter().any(|method| method == "S256"))
        {
            return Err("provider does not support S256 PKCE".into());
        }
        let metadata = discovery.provider;
        let token = metadata
            .token_endpoint()
            .ok_or("missing workforce token endpoint")?;
        let auth = metadata.authorization_endpoint();
        if https(auth.as_str())?.host_str() == https(&origin)?.host_str() {
            return Err(
                "the browser authorization endpoint needs its own hostname for cookie isolation"
                    .into(),
            );
        }
        let jwks_uri = https(metadata.jwks_uri().as_str())?;
        for url in [
            https(token.as_str())?,
            https(auth.as_str())?,
            jwks_uri.clone(),
        ] {
            if !allowed.contains(&url.origin().ascii_serialization()) {
                return Err("workforce endpoint outside configured HTTPS origins".into());
            }
        }
        if metadata.issuer().as_str() != config.issuer
            || !metadata
                .id_token_signing_alg_values_supported()
                .contains(&JWT_ALG)
            || !metadata
                .response_types_supported()
                .iter()
                .any(|r| r.as_slice() == [CoreResponseType::Code])
            || metadata
                .token_endpoint_auth_methods_supported()
                .is_some_and(|m| !m.contains(&CoreClientAuthMethod::ClientSecretBasic))
        {
            return Err("provider does not match configured issuer or required code flow".into());
        }
        let set = load_keys(&http, &jwks_uri).await?;
        let client_id = ClientId::new(config.client_id);
        let client = CoreClient::new(
            client_id.clone(),
            issuer.clone(),
            CoreJsonWebKeySet::new(vec![]),
        )
        .set_client_secret(ClientSecret::new(secret.to_owned()))
        .set_auth_uri(auth.clone())
        .set_token_uri(token.clone())
        .set_redirect_uri(RedirectUrl::new(format!("{origin}/auth/callback"))?);
        Ok(Self {
            origin,
            issuer,
            client_id,
            client,
            http,
            jwks_uri,
            keys: Mutex::new(Keys {
                set,
                loaded: Instant::now(),
                last_refresh: None,
            }),
        })
    }

    pub fn authorize(&self) -> (Url, String, String, String) {
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = self
            .client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .url();
        (
            url,
            state.secret().clone(),
            nonce.secret().clone(),
            verifier.secret().clone(),
        )
    }

    pub async fn exchange(
        &self,
        code: String,
        nonce: String,
        verifier: String,
    ) -> SignInResult<String> {
        let send = TokenTransport(self.http.clone());
        let response = self
            .client
            .exchange_code(AuthorizationCode::new(code))
            .set_pkce_verifier(PkceCodeVerifier::new(verifier))
            .request_async(&send)
            .await
            .map_err(|_| "workforce code exchange failed")?;
        let token = response.id_token().ok_or("missing workforce ID token")?;
        // CoreIdToken preserves the original signed JWT. Read its optional JWT not-before claim.
        let token = token
            .to_string()
            .parse::<WorkforceIdToken>()
            .map_err(|_| "invalid workforce ID token")?;
        let nonce = Nonce::new(nonce);
        self.subject(&token, &nonce).await
    }

    async fn subject(&self, token: &WorkforceIdToken, nonce: &Nonce) -> SignInResult<String> {
        let mut keys = self.keys.lock().await;
        if keys.loaded.elapsed() < KEY_LIFETIME {
            match self.verified_subject(token, nonce, &keys.set) {
                Ok(sub) => return Ok(sub),
                Err(ClaimsVerificationError::SignatureVerification(
                    SignatureVerificationError::NoMatchingKey,
                )) => {}
                Err(_) => return Err("invalid workforce ID token"),
            }
        }
        if keys
            .last_refresh
            .is_some_and(|t| t.elapsed() < KEY_REFRESH_INTERVAL)
        {
            return Err("workforce verification keys unavailable");
        }
        keys.last_refresh = Some(Instant::now());
        keys.set = load_keys(&self.http, &self.jwks_uri)
            .await
            .map_err(|_| "workforce verification key refresh failed")?;
        keys.loaded = Instant::now();
        self.verified_subject(token, nonce, &keys.set)
            .map_err(|_| "invalid workforce ID token")
    }

    fn verified_subject(
        &self,
        token: &WorkforceIdToken,
        nonce: &Nonce,
        keys: &CoreJsonWebKeySet,
    ) -> std::result::Result<String, ClaimsVerificationError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| ClaimsVerificationError::Other("UTC unavailable".into()))?
            .as_secs() as i64;
        let verify = CoreIdTokenVerifier::new_public_client(
            self.client_id.clone(),
            self.issuer.clone(),
            keys.clone(),
        )
        .set_allowed_algs([JWT_ALG])
        .set_issue_time_verifier_fn(move |iat| {
            if (now - 360..=now + 60).contains(&iat.timestamp()) {
                Ok(())
            } else {
                Err("invalid token issue time".into())
            }
        });
        let claims = token.claims(&verify, nonce)?;
        if claims.additional_claims().nbf.is_some_and(|nbf| nbf > now) {
            return Err(ClaimsVerificationError::Other(
                "token is not yet valid".into(),
            ));
        }
        if claims
            .authorized_party()
            .is_some_and(|party| party != &self.client_id)
            || (claims.audiences().len() > 1 && claims.authorized_party().is_none())
        {
            return Err(ClaimsVerificationError::InvalidAudience(
                "unexpected authorized party".into(),
            ));
        }
        let sub = claims.subject().as_str();
        if sub.is_empty()
            || sub.len() > 255
            || !sub.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        {
            return Err(ClaimsVerificationError::Other(
                "invalid workforce subject".into(),
            ));
        }
        Ok(sub.to_owned())
    }
}

#[cfg(test)]
mod tests;
