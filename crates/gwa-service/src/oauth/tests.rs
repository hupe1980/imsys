use super::*;
use openidconnect::core::CoreJsonWebKey;
use openssl::{hash::MessageDigest, pkey::PKey, rsa::Rsa, sign::Signer};
use serde_json::json;

const ISSUER: &str = "https://idp.example.test/realms/stack";
const DESK: &str = "https://desk.example.test";

struct Key(PKey<openssl::pkey::Private>, &'static str);

impl Key {
    fn new(kid: &'static str) -> Self {
        Self(PKey::from_rsa(Rsa::generate(2048).unwrap()).unwrap(), kid)
    }
    fn jwk(&self) -> CoreJsonWebKey {
        let rsa = self.0.rsa().unwrap();
        CoreJsonWebKey::new_rsa(
            rsa.n().to_vec(),
            rsa.e().to_vec(),
            Some(JsonWebKeyId::new(self.1.into())),
        )
    }
    fn sign(&self, header: Value, claims: Value) -> String {
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let mut signer = Signer::new(MessageDigest::sha256(), &self.0).unwrap();
        signer.update(input.as_bytes()).unwrap();
        format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(signer.sign_to_vec().unwrap())
        )
    }
}

fn tokens(keys: &[&Key]) -> AccessTokens {
    AccessTokens {
        issuers: vec![Issuer {
            issuer: ISSUER.into(),
            http: https_client(None).unwrap(),
            jwks_uri: Url::parse("https://idp.example.test/keys").unwrap(),
            keys: Mutex::new(Keys {
                set: CoreJsonWebKeySet::new(keys.iter().map(|k| k.jwk()).collect()),
                loaded: Instant::now(),
                // The tests never reach the network.
                last_refresh: Some(Instant::now()),
            }),
        }],
        resource: DESK.into(),
    }
}

fn header(kid: &str) -> Value {
    json!({"alg": "RS256", "typ": "at+jwt", "kid": kid})
}

fn claims() -> Value {
    let now = now();
    json!({"iss": ISSUER, "aud": DESK, "sub": "mako", "client_id": "mako-msb",
           "iat": now, "exp": now + 300, "jti": "1"})
}

fn with(mut value: Value, key: &str, field: Value) -> Value {
    value[key] = field;
    value
}

#[tokio::test]
async fn accepts_an_rfc_9068_token_for_the_desk() {
    let key = Key::new("k1");
    let tokens = tokens(&[&key]);
    let verified = tokens
        .verify(&key.sign(header("k1"), claims()))
        .await
        .unwrap();
    assert_eq!(
        (verified.issuer.as_str(), verified.client_id.as_str()),
        (ISSUER, "mako-msb")
    );
    // The MCP endpoint's resource, an audience list and `azp` in place of `client_id`.
    let mcp = with(claims(), "aud", json!(["other", format!("{DESK}/mcp")]));
    let mut azp = with(mcp, "azp", json!("agent"));
    azp.as_object_mut().unwrap().remove("client_id");
    assert_eq!(
        tokens
            .verify(&key.sign(header("k1"), azp))
            .await
            .unwrap()
            .client_id,
        "agent"
    );
    let typ = with(header("k1"), "typ", json!("application/at+jwt"));
    assert!(tokens.verify(&key.sign(typ, claims())).await.is_ok());
}

#[tokio::test]
async fn refuses_tokens_meant_for_something_else() {
    let key = Key::new("k1");
    let tokens = tokens(&[&key]);
    let now = now();
    let mut no_client = claims();
    no_client.as_object_mut().unwrap().remove("client_id");
    for (header, claims) in [
        // An ID token or another JWT of the same issuer.
        (with(header("k1"), "typ", json!("JWT")), claims()),
        (json!({"alg": "RS256", "kid": "k1"}), claims()),
        (
            header("k1"),
            with(claims(), "aud", json!("https://other.example.test")),
        ),
        (header("k1"), with(claims(), "exp", json!(now - 1))),
        (header("k1"), with(claims(), "iat", json!(now + 600))),
        (header("k1"), with(claims(), "nbf", json!(now + 600))),
        (header("k1"), no_client),
    ] {
        assert_eq!(
            tokens.verify(&key.sign(header, claims)).await,
            Err(Refused::Claims)
        );
    }
    let foreign = with(
        claims(),
        "iss",
        json!("https://idp.example.test/realms/other"),
    );
    assert_eq!(
        tokens.verify(&key.sign(header("k1"), foreign)).await,
        Err(Refused::UnknownIssuer)
    );
}

#[tokio::test]
async fn refuses_forged_and_unsigned_tokens() {
    let key = Key::new("k1");
    let impostor = Key::new("k1");
    let tokens = tokens(&[&key]);
    assert_eq!(
        tokens.verify(&impostor.sign(header("k1"), claims())).await,
        Err(Refused::Signature)
    );
    // An unknown key ID is refused once the refresh interval holds.
    assert_eq!(
        tokens
            .verify(&Key::new("k2").sign(header("k2"), claims()))
            .await,
        Err(Refused::Signature)
    );
    let genuine = key.sign(header("k1"), claims());
    let (_, signature) = genuine.rsplit_once('.').unwrap();
    let tampered = format!(
        "{}.{}.{signature}",
        URL_SAFE_NO_PAD.encode(header("k1").to_string()),
        URL_SAFE_NO_PAD.encode(with(claims(), "client_id", json!("esales")).to_string())
    );
    assert_eq!(tokens.verify(&tampered).await, Err(Refused::Signature));
    for alg in ["none", "HS256"] {
        let header = with(header("k1"), "alg", json!(alg));
        let unsigned = format!(
            "{}.{}.",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims().to_string())
        );
        assert_eq!(
            tokens.verify(&unsigned).await,
            Err(Refused::Signature),
            "{alg}"
        );
    }
    let critical = with(header("k1"), "crit", json!(["exp"]));
    assert_eq!(
        tokens.verify(&key.sign(critical, claims())).await,
        Err(Refused::Signature)
    );
    for malformed in ["", "a.b", "a.b.c.d", &"x".repeat(MAX_TOKEN + 1)] {
        assert_eq!(tokens.verify(malformed).await, Err(Refused::Malformed));
    }
}
