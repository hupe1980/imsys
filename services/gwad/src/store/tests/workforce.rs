//! Exercise real sessions, commit ordering and stable employee attribution.
use super::*;
use crate::store::{identity::LoginAttempt, receipts::Admission};

pub(super) async fn check(url: &str, key: &str, home: &Job, away: &Job) -> Result<()> {
    let mut admin = Store::connect(url).await?;
    let issuer = "https://workforce.example/realm";
    let subject = format!("{key}-Sub");
    let principal = format!("{key}-iam");
    let namesake = format!("{key}-other-person");
    let scope = || Some(vec![home.recipient.to_vec()]);
    let auth = |suffix: &str| format!("{key}-session-{suffix}");
    let one = auth("one");
    let two = auth("two");
    let three = auth("three");
    // A local administrator revoking an old credential while the employee
    // joins workforce must leave the newly bound grant in place.
    let local_secret = admin.grant(&principal, true, scope()).await?;
    let mut onboarding = Store::connect(url).await?;
    let mut tx = onboarding.db.begin().await?;
    super::identity::replace_grant(
        &mut tx,
        &principal,
        "Shift lead",
        Some((issuer, &subject)),
        true,
        scope(),
    )
    .await?;
    let mut local_admin = Store::connect(url).await?;
    let pid = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut local_admin.db)
        .await?;
    let employee = principal.clone();
    let revoke = tokio::spawn(async move { local_admin.revoke(&employee).await });
    wait_until_blocked(&mut admin, pid).await?;
    tx.commit().await?;
    revoke.await??;
    assert!(
        Store::authenticate(&mut admin.db, &local_secret)
            .await?
            .is_none()
    );
    assert!(
        !admin
            .issue_session(issuer, &subject.to_lowercase(), &one)
            .await?
    );
    assert!(
        !admin
            .issue_session("https://unrelated.example", &subject, &one)
            .await?
    );
    assert!(admin.issue_session(issuer, &subject, &one).await?);
    assert!(admin.issue_session(issuer, &subject, &two).await?);
    assert!(
        Store::authenticate_session(&mut admin.db, &two, "https://reconfigured.example")
            .await?
            .is_none()
    );
    assert!(Store::authenticate(&mut admin.db, &one).await?.is_none());
    assert!(admin.grant(&principal, true, None).await.is_err());
    let person = Store::authenticate_session(&mut admin.db, &one, issuer)
        .await?
        .unwrap();
    assert!(person.has_scope && person.writable);
    let mut desk = Store::connect(url).await?.acting_as(&person);
    assert!(desk.get(away.id).await.is_err());
    let before = desk
        .submit(
            "morning",
            home.recipient,
            Some(home.revision),
            Kind::Historic,
            home.window,
        )
        .await?;
    assert_eq!(before.created_by, "Shift lead");
    assert_eq!(before.created_by_id, principal);
    let callbacks = ["127.0.0.1:7100".into()];
    let Admission::Accepted(approved) = desk.accept_dispatch(before.id, 0, &callbacks).await?
    else {
        panic!("authorized dispatch")
    };
    admin.rename_identity(&principal, "Night lead").await?;
    assert_eq!(desk.get(before.id).await?.created_by, "Shift lead");
    assert_eq!(approved.employee_id, principal);
    assert_eq!(approved.employee, "Shift lead");
    assert_eq!(
        desk.submit(
            "morning",
            home.recipient,
            Some(home.revision),
            Kind::Historic,
            home.window
        )
        .await?,
        before
    );
    admin.logout(&one).await?;
    assert!(
        Store::authenticate_session(&mut admin.db, &one, issuer)
            .await?
            .is_none()
    );
    assert!(desk.get(before.id).await.is_err());
    let other_session = Store::authenticate_session(&mut admin.db, &two, issuer)
        .await?
        .unwrap();
    assert_eq!(other_session.label, "Night lead");
    let mut desk = Store::connect(url).await?.acting_as(&other_session);
    let issuance: i64 =
        sqlx::query_scalar("SELECT issuance_id FROM gwad.dispatch_receipts WHERE job_id=$1")
            .bind(before.id)
            .fetch_one(&mut admin.db)
            .await?;
    let mut tx = admin.db.begin().await?;
    assert!(
        access::authorize_issuance(&mut tx, &principal, issuance, home.gateway_id, false).await?
    );
    tx.commit().await?;

    // The worker acts on the original decision even after its browser signs out.
    let candidate = admin
        .due_receipts(None, &[], false, false)
        .await?
        .into_iter()
        .find(|c| c.job == before.id)
        .unwrap();
    let mut owner = Store::connect(url).await?;
    assert!(owner.lock_candidate(&candidate).await?);
    let mut worker = owner.receipt_worker(&candidate);
    assert_eq!(worker.claim(true, 200).await?, Some(200));
    worker
        .finish(smgw_wan::transport::Answer::Refused(
            Refusal::meter_unavailable(),
        ))
        .await?;
    worker.store.db.close().await?;
    let attempts = desk.attempts(before.id).await?;
    assert_eq!(attempts[0]["employee"], "Shift lead");
    assert_eq!(attempts[0]["employeeId"], principal);
    let waiting = desk
        .submit(
            "next-shift",
            home.recipient,
            Some(home.revision),
            Kind::Historic,
            home.window,
        )
        .await?;
    assert!(matches!(
        desk.accept_dispatch(waiting.id, 0, &callbacks).await?,
        Admission::Accepted(_)
    ));
    // Hold the gateway row while an actual submission is between authorization and commit.
    let mut writer = desk;
    let writer_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut writer.db)
        .await?;
    let mut gate = Store::connect(url).await?;
    let mut gate_tx = gate.db.begin().await?;
    sqlx::query("SELECT id FROM gwad.gateways WHERE id=$1 FOR UPDATE")
        .bind(home.gateway_id)
        .execute(&mut *gate_tx)
        .await?;
    let (recipient, revision, window) = (home.recipient, home.revision, home.window);
    let submit = tokio::spawn(async move {
        writer
            .submit(
                "racing-disable",
                recipient,
                Some(revision),
                Kind::Historic,
                window,
            )
            .await
    });
    wait_until_blocked(&mut admin, writer_pid).await?;
    let mut iam = Store::connect(url).await?;
    let iam_pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut iam.db)
        .await?;
    let sub = subject.clone();
    let disable = tokio::spawn(async move { iam.disable_identity(issuer, &sub).await });
    wait_until_blocked(&mut admin, iam_pid).await?;
    gate_tx.commit().await?;
    // Disable may win the race with the response's scoped read. Inspect the durable action independently.
    let _ = submit.await?;
    disable.await??;
    let label: String = sqlx::query_scalar(
        "SELECT created_label FROM gwad.jobs WHERE created_by=$1 AND request_key='racing-disable'",
    )
    .bind(&principal)
    .fetch_one(&mut admin.db)
    .await?;
    assert_eq!(label, "Night lead");
    admin.disable_identity(issuer, &subject).await?;
    let mut denied = Store::connect(url).await?.acting_as(&other_session);
    assert!(
        denied
            .submit(
                "after-disable",
                recipient,
                Some(revision),
                Kind::Historic,
                window
            )
            .await
            .is_err()
    );
    assert!(denied.get(before.id).await.is_err());
    assert!(!admin.issue_session(issuer, &subject, &three).await?);
    admin
        .workforce_grant(
            issuer,
            &subject,
            &principal,
            "Night lead",
            false,
            Some(vec![]),
        )
        .await?;
    assert!(
        Store::authenticate_session(&mut admin.db, &two, issuer)
            .await?
            .is_none()
    );
    let mut tx = admin.db.begin().await?;
    assert!(
        !access::authorize_issuance(&mut tx, &principal, issuance, home.gateway_id, false).await?
    );
    tx.commit().await?;
    assert!(admin.issue_session(issuer, &subject, &three).await?);
    let candidate = admin
        .due_receipts(None, &[], false, false)
        .await?
        .into_iter()
        .find(|c| c.job == waiting.id)
        .unwrap();
    let mut owner = Store::connect(url).await?;
    assert!(owner.lock_candidate(&candidate).await?);
    let mut worker = owner.receipt_worker(&candidate);
    assert!(worker.claim(true, 201).await?.is_none());
    worker.store.db.close().await?;
    let viewer = Store::authenticate_session(&mut admin.db, &three, issuer)
        .await?
        .unwrap();
    assert!(!viewer.has_scope && !viewer.writable);
    let mut viewed = Store::connect(url).await?.acting_as(&viewer);
    assert!(viewed.get(before.id).await.is_err());
    admin
        .workforce_grant(issuer, &subject, &principal, "Night lead", false, scope())
        .await?;
    assert_eq!(viewed.get(before.id).await?.created_by, "Shift lead");
    let stopped = viewed.receipt(waiting.id, 1).await?.unwrap();
    assert_eq!(stopped.reason.as_deref(), Some("authority_changed"));
    assert_eq!(stopped.attempts, 0);
    assert!(matches!(
        viewed.accept_dispatch(before.id, 0, &callbacks).await?,
        Admission::Forbidden
    ));

    assert!(
        admin
            .workforce_grant(issuer, &subject, &namesake, "Night lead", true, scope())
            .await
            .is_err()
    );
    let another = format!("{key}-namesake");
    assert!(
        admin
            .workforce_grant(issuer, &another, &principal, "Night lead", true, scope())
            .await
            .is_err()
    );
    admin
        .workforce_grant(issuer, &another, &namesake, "Night lead", true, scope())
        .await?;
    for index in 0..9 {
        assert!(
            admin
                .issue_session(issuer, &another, &auth(&index.to_string()))
                .await?
        );
    }
    assert!(
        Store::authenticate_session(&mut admin.db, &auth("0"), issuer)
            .await?
            .is_none()
    );
    let person = Store::authenticate_session(&mut admin.db, &auth("8"), issuer)
        .await?
        .unwrap();
    let mut new_person = Store::connect(url).await?.acting_as(&person);
    let new_job = new_person
        .submit("morning", recipient, Some(revision), Kind::Historic, window)
        .await?;
    assert_ne!(new_job.id, before.id);
    assert_eq!(new_job.created_by_id, namesake);
    assert_eq!(new_job.created_by, "Night lead");
    commission(
        &mut admin,
        recipient,
        [99; 32],
        &format!("{key}-workforce-replacement"),
    )
    .await?;
    let successor = new_person
        .supersede(new_job.id, revision + 1, "New certificate")
        .await?;
    admin.rename_identity(&namesake, "Relief lead").await?;
    let replaced = new_person.get(new_job.id).await?;
    assert_eq!(replaced.replaced_by.as_deref(), Some("Night lead"));
    assert_eq!(replaced.replaced_by_id.as_deref(), Some(namesake.as_str()));
    assert_eq!(successor.created_by, "Night lead");
    assert_eq!(successor.created_by_id, namesake);
    sqlx::query("UPDATE gwad.credentials SET expires_at=clock_timestamp() WHERE employee=$1")
        .bind(&namesake)
        .execute(&mut admin.db)
        .await?;
    assert!(
        Store::authenticate_session(&mut admin.db, &auth("8"), issuer)
            .await?
            .is_none()
    );

    let login = LoginAttempt {
        nonce: key.into(),
        verifier: "v".repeat(48),
        destination: "#orders".into(),
    };
    assert!(admin.save_login(key, "browser", &login).await?);
    assert!(admin.take_login(key, "other-browser").await?.is_none());
    assert_eq!(admin.take_login(key, "browser").await?.unwrap().nonce, key);
    assert!(admin.take_login(key, "browser").await?.is_none());
    // Fill the bounded table with expired and live synthetics, then admit at the limit.
    assert!(admin.save_login(key, "browser", &login).await?);
    sqlx::query("UPDATE gwad.login_attempts SET expires_at=clock_timestamp() WHERE nonce=$1")
        .bind(key)
        .execute(&mut admin.db)
        .await?;
    assert!(admin.take_login(key, "browser").await?.is_none());
    sqlx::query("INSERT INTO gwad.login_attempts(state_digest,binding_digest,nonce,verifier,destination)
        SELECT sha256(convert_to($1||i::text,'UTF8')),sha256(int4send(i)),$1,repeat('v',48),'#orders' FROM generate_series(1,1023) i")
        .bind(key).execute(&mut admin.db).await?;
    assert!(admin.save_login(key, "browser", &login).await?);
    assert!(!admin.save_login(&auth("full"), "browser", &login).await?);
    sqlx::query("UPDATE gwad.login_attempts SET expires_at=clock_timestamp() WHERE nonce=$1")
        .bind(key)
        .execute(&mut admin.db)
        .await?;
    assert!(admin.prune_expired().await?);
    let retained: i64 =
        sqlx::query_scalar("SELECT count(*) FROM gwad.login_attempts WHERE nonce=$1")
            .bind(key)
            .fetch_one(&mut admin.db)
            .await?;
    assert_eq!(retained, 1024 - 256);
    let remaining: i64 =
        sqlx::query_scalar("SELECT count(*) FROM gwad.credentials WHERE employee=$1")
            .bind(&namesake)
            .fetch_one(&mut admin.db)
            .await?;
    assert_eq!(remaining, 0);
    sqlx::query("DELETE FROM gwad.login_attempts WHERE nonce=$1")
        .bind(key)
        .execute(&mut admin.db)
        .await?;
    admin.disable_identity(issuer, &subject).await?;
    admin.disable_identity(issuer, &another).await?;
    Ok(())
}

async fn wait_until_blocked(admin: &mut Store, pid: i32) -> Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT cardinality(pg_blocking_pids($1))>0")
                .bind(pid)
                .fetch_one(&mut admin.db)
                .await?;
            if waiting {
                return Result::Ok(());
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await??;
    Ok(())
}
