mod accounts;
mod limits;
mod management;
mod receipts;
mod workforce;
use super::*;
use smgw_wan::trigger::Refusal;
use std::{path::Path, process::Command, time::SystemTime};

#[test]
fn remote_database_requires_hostname_verification() -> Result<()> {
    assert!(matches!(
        options("postgres://db.example/gwad?sslmode=disable")?.get_ssl_mode(),
        PgSslMode::VerifyFull
    ));
    assert!(matches!(
        options("postgres://127.0.0.1/gwad?sslmode=disable")?.get_ssl_mode(),
        PgSslMode::Disable
    ));
    Ok(())
}

/// Make the outcome transaction of `job` fail at its event, after the state update.
pub(crate) async fn refuse_events(db: &mut PgConnection, job: i64, on: bool) -> Result<()> {
    let name = format!("refuse_order_{job}");
    let sql = if on {
        format!(
            "CREATE FUNCTION gwad.{name}() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'refused'; END $$;
             CREATE TRIGGER {name} BEFORE INSERT ON gwad.outbox FOR EACH ROW
             WHEN (NEW.data->>'order' = '{job}') EXECUTE FUNCTION gwad.{name}();"
        )
    } else {
        format!("DROP TRIGGER {name} ON gwad.outbox; DROP FUNCTION gwad.{name}();")
    };
    // `job` is an integer, so the statement holds no outside text.
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(db).await?;
    Ok(())
}

pub(crate) async fn commission(
    store: &mut Store,
    recipient: [u8; 9],
    pin: [u8; 32],
    key: &str,
) -> Result<()> {
    commission_as(store, recipient, pin, key, inventory::Edition::V2_0).await
}

pub(crate) async fn commission_as(
    store: &mut Store,
    recipient: [u8; 9],
    pin: [u8; 32],
    key: &str,
    tr_edition: inventory::Edition,
) -> Result<()> {
    use inventory::{Intent, Route};
    let changes = [Intent {
        recipient: recipient.iter().map(|b| format!("{b:02x}")).collect(),
        route: Some(Route {
            name: "Test gateway".into(),
            bundle: "test".into(),
            callback: "127.0.0.1:7100".parse()?,
            wakeup: "127.0.0.1:7101".parse()?,
            tr_edition,
            tr_certificate: None,
            pin: pin.iter().map(|b| format!("{b:02x}")).collect(),
            certificate_expires: "2028-12-11T00:00:00Z".into(),
        }),
    }];
    let preview = store.preview_inventory(&changes).await?;
    store
        .apply_inventory(&changes, &preview, key, "fixture")
        .await?;
    Ok(())
}

#[tokio::test]
async fn postgres_contract() -> Result<()> {
    let Ok(url) = env::var("GWAD_TEST_DATABASE_URL") else {
        let wrapper = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../xtask/gwad-postgres.py");
        let status = Command::new("python3")
            .arg(wrapper)
            .arg("--")
            .arg(env::current_exe()?)
            .args(["--exact", "store::tests::postgres_contract", "--nocapture"])
            .status()?;
        assert!(status.success(), "PostgreSQL contract test failed");
        return Ok(());
    };
    let url = super::isolated_database(&url).await?;
    let mut a = Store::connect(&url).await?;
    let mut b = Store::connect(&url).await?;
    let (ia, ib) = tokio::join!(a.init(), b.init());
    ia?;
    ib?;
    // SR-001: the administrator never holds a reading (TR-03109-1 v2.0 §2.2.3).
    let held: Vec<String> = sqlx::query_scalar(
        "SELECT table_name || '.' || column_name FROM information_schema.columns
         WHERE table_schema = 'gwad'
           AND (column_name ~* '(value|coefficient|scale|obis|reading|record)'
                OR table_name ~* '(record|reading|value)')",
    )
    .fetch_all(&mut a.db)
    .await?;
    assert!(
        held.is_empty(),
        "gwad's schema can hold a reading: {held:?}"
    );
    let nonce: u64 = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_nanos()
        .try_into()?;
    let mut recipient = *b"\x0eTST\x00\x00\x00\x00\x00";
    recipient[5..].copy_from_slice(&((nonce % 100_000_000) as u32).to_be_bytes());
    let key = format!("contract-{nonce}");
    let token = a.grant(&key, false, Some(vec![recipient.to_vec()])).await?;
    assert!(Store::authenticate(&mut b.db, &token).await?.is_some());
    sqlx::query("UPDATE gwad.operators SET expires_at=clock_timestamp() WHERE employee=$1")
        .bind(&key)
        .execute(&mut a.db)
        .await?;
    assert!(Store::authenticate(&mut b.db, &token).await?.is_none());
    a.revoke(&key).await?;
    let pin = [3; 32];
    commission(&mut a, recipient, pin, &key).await?;
    let window = ProfileWindow::new(-900)?;
    let (one, two) = tokio::join!(
        a.submit(&key, recipient, Some(1), Kind::Historic, window),
        b.submit(&key, recipient, Some(1), Kind::Historic, window)
    );
    let job = one?;
    assert_eq!(job, two?);
    let reused = a
        .submit(
            &key,
            recipient,
            Some(1),
            Kind::Historic,
            ProfileWindow::default(),
        )
        .await;
    assert!(reused.is_err_and(|e| e.is::<super::Reused>()));
    assert!(
        a.submit(&key, recipient, Some(2), Kind::Historic, window)
            .await
            .is_err()
    );
    // REF-1: printable ASCII with inner spaces, nothing at either end or beyond ASCII.
    for invalid in [" leading", "trailing ", "tab\there", "zähler", ""] {
        assert!(
            a.submit(invalid, recipient, Some(1), Kind::Historic, window)
                .await
                .is_err()
        );
    }
    let spaced = a
        .submit(
            &format!("{key} order #7"),
            recipient,
            Some(1),
            Kind::Historic,
            window,
        )
        .await?;
    assert_eq!(
        spaced,
        a.submit(
            &format!("{key} order #7"),
            recipient,
            Some(1),
            Kind::Historic,
            window
        )
        .await?
    );
    let race_key = format!("{key}-conflict");
    let (left, right) = tokio::join!(
        a.submit(&race_key, recipient, Some(1), Kind::Historic, window),
        b.submit(&race_key, recipient, Some(2), Kind::Historic, window)
    );
    let (winner, conflict) = match (left, right) {
        (Ok(job), Err(error)) | (Err(error), Ok(job)) => (job, error),
        other => panic!("expected exactly one committed target: {other:?}"),
    };
    assert!(conflict.is::<super::Reused>() || conflict.to_string().contains("revision changed"));
    assert_eq!(b.get(winner.id).await?, winner);

    // REF-4: a repeat that cannot wait for the first transaction gets lock_not_available,
    // which the API answers with 409 and Retry-After.
    let held_key = format!("{key}-held");
    let mut holder = Store::connect(&url).await?;
    let mut first = holder.db.begin().await?;
    sqlx::query(
        "INSERT INTO gwad.jobs(request_key,gateway_id,revision,peer_pin,kind,first_utc)
         SELECT $1,g.id,r.revision,r.peer_pin,'historic',$3 FROM gwad.gateways g
         JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
         WHERE g.recipient=$2",
    )
    .bind(&held_key)
    .bind(recipient.as_slice())
    .bind(window.first())
    .execute(&mut *first)
    .await?;
    let repeat = Store::connect(&url)
        .await?
        .submit(&held_key, recipient, None, Kind::Historic, window)
        .await
        .expect_err("the repeat must not pass the uncommitted first request");
    let code = repeat
        .downcast_ref::<sqlx::Error>()
        .and_then(|e| e.as_database_error())
        .and_then(|e| e.code())
        .map(|c| c.into_owned());
    assert_eq!(code.as_deref(), Some("55P03"), "{repeat}");
    first.rollback().await?;

    let sibling = a
        .submit(
            &format!("{key}-b"),
            recipient,
            Some(1),
            Kind::Historic,
            window,
        )
        .await?;
    let mut other = recipient;
    other[4] = 1;
    commission(&mut b, other, pin, &format!("{key}-other")).await?;
    let separate = b
        .submit(&format!("{key}-c"), other, Some(1), Kind::Historic, window)
        .await?;
    let token = a.grant(&key, true, None).await?;
    let employee = Store::authenticate(&mut a.db, &token).await?.unwrap();
    let mut stale_store = Store::connect(&url).await?.acting_as(&employee);
    let mut stale_worker = Store::connect(&url)
        .await?
        .acting_as(&employee)
        .try_worker(&job)
        .await?;
    a.grant(&key, true, None).await?;
    assert!(stale_store.get(job.id).await.is_err());
    assert!(
        stale_store
            .submit(&key, recipient, Some(1), Kind::Historic, window)
            .await
            .is_err()
    );
    assert!(stale_store.supersede(job.id, 2, "replaced").await.is_err());
    assert!(stale_worker.reserve(99).await.is_err());
    stale_worker.store.db.close().await?;
    let mut first = a.try_worker(&job).await?;
    assert_eq!(first.reserve(100).await?, Some(100));
    assert!(
        Store::connect(&url)
            .await?
            .try_worker(&sibling)
            .await
            .is_err()
    );
    let mut independent = b.try_worker(&separate).await?;
    assert_eq!(independent.reserve(100).await?, Some(100));
    independent
        .finish(Answer::Refused(Refusal::meter_unavailable()))
        .await?;
    assert_eq!(
        independent.get().await?.state,
        State::Failed(Some(Refusal::meter_unavailable()))
    );

    // Terminate the backend while the worker is still alive. Its session
    // cannot reconnect implicitly and commit a late response.
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut first.store.db)
        .await?;
    let terminated: bool = sqlx::query_scalar("SELECT pg_terminate_backend($1, 3000)")
        .bind(pid)
        .fetch_one(&mut independent.store.db)
        .await?;
    assert!(terminated);
    assert!(
        first
            .finish(Answer::Refused(Refusal::meter_unavailable()))
            .await
            .is_err()
    );
    let mut resumed = Store::connect(&url).await?.try_worker(&job).await?;
    assert_eq!(resumed.get().await?.state, State::Pending);
    assert!(resumed.reserve(99).await.is_err());
    assert_eq!(resumed.reserve(100).await?, None);
    assert_eq!(resumed.reserve(101).await?, Some(101));
    resumed.attempt = Some(100);
    assert!(resumed.finish(Answer::Accepted).await.is_err());
    resumed.attempt = Some(101);
    resumed.finish(Answer::Accepted).await?;
    assert!(
        resumed
            .finish(Answer::Refused(Refusal::meter_unavailable()))
            .await
            .is_err()
    );
    assert_eq!(
        Store::connect(&url).await?.get(job.id).await?.state,
        State::Accepted
    );
    assert!(
        Store::connect(&url)
            .await?
            .supersede(job.id, 5, "renewed")
            .await
            .is_err()
    );
    assert!(
        Store::connect(&url)
            .await?
            .supersede(separate.id, 5, "renewed")
            .await
            .is_err()
    );
    receipts::check(&url, &key, other, window)
        .await
        .map_err(|e| format!("receipt admission contract: {e}"))?;
    receipts::grant_waits_for_claim(&url, &key, other)
        .await
        .map_err(|e| format!("grant during a claim: {e}"))?;
    resumed.store.db.close().await?;
    independent.store.db.close().await?;
    dispatch::test_worker(&url, &key, sibling.id, separate.id).await?;
    workforce::check(&url, &key, &sibling, &separate).await?;
    accounts::check(&url, &key, recipient)
        .await
        .map_err(|e| format!("account contract: {e}"))?;
    rollover_contract(&url, &key, other, window).await
}

async fn rollover_contract(
    url: &str,
    key: &str,
    mut recipient: [u8; 9],
    window: ProfileWindow,
) -> Result<()> {
    recipient[4] = 2;
    let key = format!("{key}-rollover");
    let old_pin = [1; 32];
    let new_pin = [2; 32];
    let reason = "Zertifikat für Standort erneuert";
    let mut a = Store::connect(url).await?;
    let mut b = Store::connect(url).await?;
    commission(&mut a, recipient, old_pin, &format!("{key}-first")).await?;
    let original = a
        .submit(&key, recipient, Some(1), Kind::Historic, window)
        .await?;
    assert!(a.supersede(original.id, 1, reason).await.is_err());
    commission(&mut a, recipient, new_pin, &format!("{key}-second")).await?;
    for invalid in ["", "  ", "one\ntwo", "action\x1b", &"é".repeat(129)] {
        assert!(a.supersede(original.id, 2, invalid).await.is_err());
    }
    assert!(a.supersede(-1, 2, reason).await.is_err());

    // Inspect visibility from another session, then roll back both writes.
    let mut tx = a.db.begin().await?;
    let aborted =
        rollover::replace_pending(&mut tx, original.id, 2, reason, "local-cli", None).await?;
    assert_eq!(b.get(original.id).await?, original);
    assert!(b.get(aborted).await.is_err());
    tx.rollback().await?;
    assert!(b.get(aborted).await.is_err());
    assert_eq!(b.get(original.id).await?, original);

    let (x, y) = tokio::join!(
        a.supersede(original.id, 2, reason),
        b.supersede(original.id, 2, reason)
    );
    let next = x?;
    assert_eq!(next, y?);
    assert_eq!(
        (next.predecessor, next.recipient, next.window, next.pin),
        (Some(original.id), recipient, Some(window), new_pin)
    );
    let retired = a
        .submit(&key, recipient, Some(1), Kind::Historic, window)
        .await?;
    assert_eq!(retired.id, original.id);
    assert_eq!(
        retired.state,
        State::Superseded {
            successor: next.id,
            replacement_pin: new_pin,
            reason: reason.into()
        }
    );
    assert!(a.supersede(original.id, 2, "different").await.is_err());
    assert!(a.supersede(original.id, 3, reason).await.is_err());
    let worker = Store::connect(url).await?.try_worker(&next).await?;
    assert_eq!(b.supersede(original.id, 2, reason).await?, next);
    assert!(b.supersede(next.id, 3, reason).await.is_err());
    worker.store.db.close().await?;
    let second_key = format!("{key}-race");
    let another = a
        .submit(&second_key, recipient, Some(2), Kind::Historic, window)
        .await?;
    commission(&mut a, recipient, [3; 32], &format!("{key}-third")).await?;
    let third = b.supersede(next.id, 3, reason).await?;
    assert_eq!(third.predecessor, Some(next.id));
    let replay = b.supersede(original.id, 2, reason).await?;
    assert_eq!(replay.id, next.id);
    assert_eq!(replay.predecessor, Some(original.id));
    assert!(matches!(replay.state, State::Superseded {successor, ..} if successor == third.id));
    let (one, two) = tokio::join!(
        a.supersede(another.id, 3, reason),
        b.supersede(another.id, 3, "emergency renewal")
    );
    match (one, two) {
        (Ok(winner), Err(conflict)) | (Err(conflict), Ok(winner)) => {
            assert!(
                conflict
                    .to_string()
                    .contains("different revision or reason")
            );
            assert!(matches!(a.get(another.id).await?.state,
                State::Superseded { successor, .. } if successor == winner.id));
        }
        other => panic!("expected one rollover and one conflict: {other:?}"),
    }

    // SR-003: a gateway without the WAN-API takes no new order, by either route.
    let pending = a
        .submit(
            &format!("{key}-edition"),
            recipient,
            None,
            Kind::State,
            None,
        )
        .await?;
    let v1 = inventory::Edition::V1_1;
    commission_as(&mut a, recipient, [4; 32], &format!("{key}-v1"), v1).await?;
    for refused in [
        a.submit("no-wan-api", recipient, None, Kind::State, None)
            .await,
        a.supersede(pending.id, 4, reason).await,
    ] {
        assert!(refused.unwrap_err().to_string().contains("no WAN-API"));
    }
    assert_eq!(a.get(pending.id).await?, pending);
    let repeated = a
        .submit(
            &format!("{key}-edition"),
            recipient,
            None,
            Kind::State,
            None,
        )
        .await?;
    assert_eq!(repeated, pending);
    Ok(())
}
