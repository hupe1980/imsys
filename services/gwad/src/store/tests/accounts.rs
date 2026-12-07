//! Platform accounts (038): a bound client places orders in its scope, never
//! decides, and loses access at once when revoked.
use super::*;
use crate::store::{
    accounts::{Client, Role},
    receipts::Admission,
};

pub(super) async fn check(url: &str, key: &str, base: [u8; 9]) -> Result<()> {
    let mut admin = Store::connect(url).await?;
    // Two gateways of its own: the contract's earlier steps retire theirs.
    let (mut home, mut away) = (base, base);
    home[4] = 0xa1;
    away[4] = 0xa2;
    super::commission(&mut admin, home, [0xa1; 32], &format!("{key}-home")).await?;
    super::commission(&mut admin, away, [0xa2; 32], &format!("{key}-away")).await?;
    let issuer = "https://idp.example.test/realms/stack";
    let name = format!("{key}-mako");
    let client = format!("{key}-mako-msb");
    let token = format!("{key}.header.signature");
    let scope = || Some(vec![home.to_vec()]);
    let expires = (SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs()
        + 300) as i64;
    let bound = |token| {
        let client = client.clone();
        async move {
            let mut db = Store::connect(url).await?;
            let client = Client {
                issuer,
                client_id: &client,
                expires,
            };
            Store::authenticate_account(&mut db.db, token, client).await
        }
    };

    admin
        .create_account(
            &name,
            "mako MSB",
            Role::Submitter,
            (issuer, &client),
            scope(),
        )
        .await?;
    // An account's name and client are its own; an employee cannot take either.
    for (other, client) in [
        (name.as_str(), "fresh-client"),
        (&format!("{key}-twin"), client.as_str()),
    ] {
        assert!(
            admin
                .create_account(other, "Twin", Role::Viewer, (issuer, client), None)
                .await
                .is_err()
        );
    }
    assert!(admin.grant(&name, true, None).await.is_err());
    let employee = format!("{key}-person");
    admin.grant(&employee, true, None).await?;
    assert!(
        admin
            .create_account(&employee, "Person", Role::Viewer, (issuer, "c"), None)
            .await
            .is_err()
    );
    admin.revoke(&name).await?;

    // Only the token's digest is stored, and only while it is valid.
    let account = bound(&token).await?.expect("bound client");
    assert!(account.account && account.writable);
    let stored: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM gwad.credentials WHERE employee=$1 AND expires_at<=to_timestamp($2)",
    )
    .bind(&name)
    .bind(expires as f64)
    .fetch_one(&mut admin.db)
    .await?;
    assert_eq!(stored, 1);
    // SR-004: the desk keeps the token's SHA-256, never the token.
    let digest_only: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM gwad.credentials WHERE employee=$1 AND digest=sha256($2::bytea))",
    )
    .bind(&name)
    .bind(token.as_bytes())
    .fetch_one(&mut admin.db)
    .await?;
    assert!(digest_only);

    // It places orders in its scope and is named on them; it never decides.
    let mut platform = Store::connect(url).await?.acting_as(&account);
    let window = ProfileWindow::new(1800)?;
    let order = platform
        .submit(
            &format!("{key}-platform"),
            home,
            None,
            Kind::Historic,
            window,
        )
        .await?;
    assert_eq!(
        (order.created_by_id.as_str(), order.created_by.as_str()),
        (name.as_str(), "mako MSB")
    );
    assert!(
        platform
            .submit(
                &format!("{key}-outside"),
                away,
                None,
                Kind::Historic,
                window
            )
            .await
            .is_err()
    );
    assert!(matches!(
        platform.accept_dispatch(order.id, 0, &[]).await?,
        Admission::Forbidden
    ));
    let refused = platform
        .supersede(order.id, order.revision, "renewal")
        .await;
    assert!(refused.is_err_and(|e| e.to_string().contains("stay with people")));

    // A client nobody bound, or bound on another issuer, gets nothing.
    let mut db = Store::connect(url).await?;
    let stranger = Client {
        issuer,
        client_id: "unbound",
        expires,
    };
    assert!(
        Store::authenticate_account(&mut db.db, &format!("{key}.x.y"), stranger)
            .await?
            .is_none()
    );
    let elsewhere = Client {
        issuer: "https://idp.example.test/realms/other",
        client_id: &client,
        expires,
    };
    assert!(
        Store::authenticate_account(&mut db.db, &format!("{key}.x.z"), elsewhere)
            .await?
            .is_none()
    );

    // Revocation takes the next request, whatever the token's lifetime; the
    // binding and the order's attribution stay.
    admin.revoke_account(&name).await?;
    assert!(Store::authenticate(&mut db.db, &token).await?.is_none());
    assert!(bound(&token).await?.is_none());
    assert!(admin.revoke_account(&name).await.is_err());
    let listed = admin.accounts().await?;
    let entry = listed.iter().find(|a| a.name == name).expect("listed");
    assert!(entry.revoked && entry.role == "submitter");
    assert_eq!(admin.get(order.id).await?.created_by_id, name);

    // A viewer reads everything it is granted and writes nothing.
    let viewer = format!("{key}-agent");
    admin
        .create_account(
            &viewer,
            "Ops agent",
            Role::Viewer,
            (issuer, &format!("{key}-agent")),
            None,
        )
        .await?;
    let agent = Client {
        issuer,
        client_id: &format!("{key}-agent"),
        expires,
    };
    let agent = Store::authenticate_account(&mut db.db, &format!("{key}.agent.t"), agent)
        .await?
        .expect("viewer");
    assert!(agent.account && !agent.writable && agent.has_scope);
    Ok(())
}
