use super::*;
use openidconnect::{
    IdTokenClaims, JsonWebKeyId, PrivateSigningKey, core::CoreRsaPrivateSigningKey,
};
use openssl::{
    rsa::Rsa,
    ssl::{SslAcceptor, SslFiletype, SslMethod},
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    process::Command,
    thread,
};

fn signing_key(kid: &str) -> CoreRsaPrivateSigningKey {
    let key = Rsa::generate(2048).unwrap();
    let pem = key.private_key_to_pem().unwrap();
    CoreRsaPrivateSigningKey::from_pem(
        std::str::from_utf8(&pem).unwrap(),
        Some(JsonWebKeyId::new(kid.into())),
    )
    .unwrap()
}

fn token(claims: Value, key: &CoreRsaPrivateSigningKey) -> WorkforceIdToken {
    WorkforceIdToken::new(
        serde_json::from_value::<IdTokenClaims<Validity, CoreGenderClaim>>(claims).unwrap(),
        key,
        JWT_ALG,
        None,
        None,
    )
    .unwrap()
}

#[test]
fn provider_configuration_limits_https_origins() {
    assert_eq!(
        origin("https://host.example:443/").unwrap(),
        "https://host.example"
    );
    for invalid in [
        "http://id.example",
        "https://id.example/desk",
        "https://u:p@id.example",
        "https://id.example/?x=1",
        "https://id.example/#fragment",
    ] {
        assert!(origin(invalid).is_err());
    }
}

#[tokio::test]
async fn verifies_claims_and_refreshes_only_for_unknown_keys() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let pem = dir.path().join("issuer.pem");
    let private = dir.path().join("issuer.key");
    let status = Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "1",
            "-subj",
            "/CN=127.0.0.1",
            "-addext",
            "subjectAltName=IP:127.0.0.1",
            "-addext",
            "basicConstraints=critical,CA:FALSE",
            "-keyout",
        ])
        .arg(&private)
        .arg("-out")
        .arg(&pem)
        .output()?;
    assert!(
        status.status.success(),
        "could not initialize local HTTPS fixture"
    );
    let tcp = TcpListener::bind("127.0.0.1:0")?;
    let issuer = format!("https://{}", tcp.local_addr()?);
    let keys_url = format!("{issuer}/keys");
    let mut tls = SslAcceptor::mozilla_intermediate(SslMethod::tls_server())?;
    tls.set_certificate_file(&pem, SslFiletype::PEM)?;
    tls.set_private_key_file(private, SslFiletype::PEM)?;
    let tls = tls.build();

    let first = signing_key("first");
    let second = signing_key("second");
    let unknown = signing_key("missing");
    let first_keys = CoreJsonWebKeySet::new(vec![first.as_verification_key()]);
    let rotated_keys = CoreJsonWebKeySet::new(vec![second.as_verification_key()]);
    let metadata = json!({"issuer":issuer,"authorization_endpoint":format!("{issuer}/authorize"),
        "token_endpoint":format!("{issuer}/token"),"jwks_uri":keys_url,"response_types_supported":["code"],
        "subject_types_supported":["public"],"id_token_signing_alg_values_supported":["RS256"]});
    // Each response gets a new TLS connection. Exactly one refresh follows discovery and initial keys.
    let responses = [
        metadata.to_string(),
        serde_json::to_string(&first_keys)?,
        serde_json::to_string(&rotated_keys)?,
    ];
    let server = thread::spawn(move || -> std::result::Result<(), String> {
        for response in responses {
            let (tcp, _) = tcp.accept().map_err(|e| e.to_string())?;
            tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut stream = tls.accept(tcp).map_err(|e| e.to_string())?;
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
            }
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",response.len(),response).map_err(|e|e.to_string())?;
        }
        Ok(())
    });

    fs::write(dir.path().join("secret"), "private-secret")?;
    let path = dir.path().join("provider.json");
    fs::write(
        &path,
        serde_json::to_vec(&json!({"issuer":issuer,"origin":"https://desk.example",
        "client_id":"desk","client_secret_file":"secret","ca_file":"issuer.pem"}))?,
    )?;
    let provider = Provider::load(&path).await?;
    let (url, state, nonce, verifier) = provider.authorize();
    let params = url
        .query_pairs()
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(params["scope"], "openid");
    assert_eq!(params["response_type"], "code");
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["redirect_uri"], "https://desk.example/auth/callback");
    assert_eq!(params["state"], state);
    assert_eq!(params["nonce"], nonce);
    assert_ne!(params["code_challenge"], verifier);
    let nonce = Nonce::new(nonce);
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let claims = json!({"sub":"employee-1","iss":issuer,"aud":"desk","iat":now,"exp":now+300,"nonce":nonce.secret()});
    assert_eq!(
        provider
            .subject(&token(claims.clone(), &first), &nonce)
            .await?,
        "employee-1"
    );
    for (field, bad) in [
        ("iss", json!("https://another.example")),
        ("aud", json!("another-client")),
        ("azp", json!("another-client")),
        ("nonce", json!("other-attempt")),
        ("exp", json!(now - 1)),
        ("iat", json!(now + 120)),
        ("nbf", json!(now + 120)),
    ] {
        let mut changed = claims.clone();
        changed[field] = bad;
        assert!(
            provider
                .subject(&token(changed, &first), &nonce)
                .await
                .is_err(),
            "{field}"
        );
    }
    let wrong_signature = signing_key("first");
    assert!(
        provider
            .subject(&token(claims.clone(), &wrong_signature), &nonce)
            .await
            .is_err()
    );
    assert!(provider.keys.lock().await.last_refresh.is_none());
    assert_eq!(
        provider
            .subject(&token(claims.clone(), &second), &nonce)
            .await?,
        "employee-1"
    );
    let refreshed = provider.keys.lock().await.last_refresh.unwrap();
    assert!(
        provider
            .subject(&token(claims, &unknown), &nonce)
            .await
            .is_err()
    );
    assert_eq!(provider.keys.lock().await.last_refresh, Some(refreshed));
    assert!(server.join().unwrap().is_ok());
    Ok(())
}
