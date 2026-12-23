use super::*;
use crate::store::Kind;
use crate::store::tests::refuse_events;
use smgw_wan::transport::Answer;
use smgw_wan::trigger::Refusal;

pub(in crate::store) async fn test_worker(
    url: &str,
    employee: &str,
    id: i64,
    other: i64,
) -> Result<()> {
    use crate::store::receipts::Admission;
    let mut db = Store::connect(url).await?;
    let job = db.get(id).await?;
    let employee = format!("{employee}-dispatch");
    let token = db
        .grant(&employee, true, Some(vec![job.recipient.to_vec()]))
        .await?;
    let actor = Store::authenticate(&mut db.db, &token).await?.unwrap();
    let mut desk = Store::connect(url).await?.acting_as(&actor);
    let listeners = ["127.0.0.1:7100".to_string()];
    let candidate = Candidate {
        job: id,
        number: 1,
        gateway: job.gateway_id,
        due: String::new(),
    };
    async fn worker(url: &str, c: &Candidate) -> Result<Worker> {
        let mut db = Store::connect(url).await?;
        assert!(db.lock_candidate(c).await?);
        Ok(db.receipt_worker(c))
    }
    assert!(matches!(
        desk.accept_dispatch(id, 0, &listeners).await?,
        Admission::Accepted(_)
    ));
    let mut cli = Store::connect(url).await?.try_worker(&job).await?;
    assert!(cli.ensure_one_shot_available().await.is_err());
    assert!(cli.reserve(111).await.is_err());
    cli.store.db.close().await?;
    // A claim without a committed reservation costs nothing after a process restart.
    worker(url, &candidate).await?.store.db.close().await?;
    let mut first = worker(url, &candidate).await?;
    assert_eq!(first.claim(true, 111).await?, Some(111));
    let mut competing = Store::connect(url).await?;
    assert!(!competing.lock_candidate(&candidate).await?);
    // Drop the physical DB connection while its network exchange is in flight.
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut first.store.db)
        .await?;
    sqlx::query("SELECT pg_terminate_backend($1,3000)")
        .bind(pid)
        .execute(&mut db.db)
        .await?;
    let dead = first
        .guard_exchange(std::future::pending::<std::io::Result<Answer>>())
        .await;
    assert!(dead.is_err());
    assert!(
        first
            .finish(Answer::Refused(Refusal::meter_unavailable()))
            .await
            .is_err()
    );
    let mut next = worker(url, &candidate).await?;
    assert_eq!(next.claim(true, 112).await?, None);
    let receipt = desk.receipt(id, 1).await?.unwrap();
    assert_eq!(receipt.reason.as_deref(), Some("delivery_unknown"));
    assert_eq!(receipt.attempts, 1);
    // Backoff after an abandoned send is anchored to its journaled reservation.
    let wait:f64=sqlx::query_scalar("SELECT extract(epoch FROM (d.next_eligible_at-a.reserved_at))::float8
        FROM gwad.dispatch_receipts d JOIN gwad.dispatch_attempts a ON (a.job_id,a.wakeup_utc)=(d.job_id,d.last_wakeup)
        WHERE d.job_id=$1").bind(id).fetch_one(&mut db.db).await?;
    assert_eq!(wait, 5.0);
    async fn make_due(db: &mut Store, id: i64) -> Result<()> {
        sqlx::query("UPDATE gwad.dispatch_receipts SET next_eligible_at=clock_timestamp() WHERE job_id=$1 AND next_eligible_at IS NOT NULL")
            .bind(id).execute(&mut db.db).await?;
        Ok(())
    }
    make_due(&mut db, id).await?;
    assert_eq!(next.claim(true, 111).await?, None);
    assert_eq!(desk.receipt(id, 1).await?.unwrap().attempts, 1);
    make_due(&mut db, id).await?;
    assert_eq!(next.claim(true, 112).await?, Some(112));
    next.failed_attempt(false).await?;
    let retry = desk.receipt(id, 1).await?.unwrap();
    assert_eq!(retry.state, "retry_wait");
    let delay:bool=sqlx::query_scalar("SELECT next_eligible_at>=clock_timestamp()+interval '29s' FROM gwad.dispatch_receipts WHERE job_id=$1 AND number=1")
        .bind(id).fetch_one(&mut db.db).await?;
    assert!(delay);
    make_due(&mut db, id).await?;
    assert_eq!(next.claim(true, 113).await?, Some(113));
    next.failed_attempt(false).await?;
    assert_eq!(
        desk.receipt(id, 1).await?.unwrap().reason.as_deref(),
        Some("attempts_exhausted")
    );
    next.store.db.close().await?;
    assert!(matches!(
        desk.accept_dispatch(id, 1, &listeners).await?,
        Admission::Accepted(_)
    ));
    let mut candidate = Candidate {
        number: 2,
        ..candidate
    };
    let replacement = db.grant(&employee, true, None).await?;
    let new_actor = Store::authenticate(&mut db.db, &replacement)
        .await?
        .unwrap();
    let mut desk = Store::connect(url).await?.acting_as(&new_actor);
    let mut rotated = worker(url, &candidate).await?;
    assert_eq!(rotated.claim(true, 114).await?, None);
    assert_eq!(
        desk.receipt(id, 2).await?.unwrap().reason.as_deref(),
        Some("authority_changed")
    );
    rotated.store.db.close().await?;
    for (number, expected) in [(3, "target_changed"), (4, "expired")] {
        assert!(matches!(
            desk.accept_dispatch(id, number - 1, &listeners).await?,
            Admission::Accepted(_)
        ));
        candidate.number = number;
        if number == 4 {
            sqlx::query("UPDATE gwad.dispatch_receipts SET expires_at=clock_timestamp() WHERE job_id=$1 AND number=4")
                .bind(id).execute(&mut db.db).await?;
        }
        let mut stale = worker(url, &candidate).await?;
        assert_eq!(stale.claim(false, 115).await?, None);
        assert_eq!(
            desk.receipt(id, number).await?.unwrap().reason.as_deref(),
            Some(expected)
        );
        stale.store.db.close().await?;
    }
    // A receipt admitted after a CLI reservation is settled by that same CLI transaction.
    let mut cli = Store::connect(url).await?.try_worker(&job).await?;
    assert_eq!(cli.reserve(116).await?, Some(116));
    assert!(matches!(
        desk.accept_dispatch(id, 4, &listeners).await?,
        Admission::Accepted(_)
    ));
    cli.finish(Answer::Refused(Refusal::meter_unavailable()))
        .await?;
    let external = desk.receipt(id, 5).await?.unwrap();
    assert_eq!(
        (
            external.state.as_str(),
            external.attempts,
            external.reason.as_deref()
        ),
        ("closed", 0, Some("external_completion"))
    );
    cli.store.db.close().await?;
    let pending = db
        .submit(
            &format!("{employee}-atomic"),
            job.recipient,
            Some(job.revision),
            Kind::Historic,
            job.window,
        )
        .await?;
    assert!(matches!(
        desk.accept_dispatch(pending.id, 0, &listeners).await?,
        Admission::Accepted(_)
    ));
    let candidate = Candidate {
        job: pending.id,
        number: 1,
        ..candidate
    };
    let mut current = worker(url, &candidate).await?;
    assert_eq!(current.claim(true, 117).await?, Some(117));
    refuse_events(&mut db.db, pending.id, true).await?;
    assert!(current.finish(Answer::Accepted).await.is_err());
    assert!(matches!(
        db.get(pending.id).await?.state,
        crate::State::Pending
    ));
    assert_eq!(desk.receipt(pending.id, 1).await?.unwrap().state, "running");
    refuse_events(&mut db.db, pending.id, false).await?;
    // Discard the authenticated result between network completion and the result transaction.
    current.store.db.close().await?;
    let mut recovered = worker(url, &candidate).await?;
    assert_eq!(recovered.claim(true, 118).await?, None);
    make_due(&mut db, pending.id).await?;
    assert_eq!(recovered.claim(true, 118).await?, Some(118));
    recovered.finish(Answer::Accepted).await?;
    let receipt = desk.receipt(pending.id, 1).await?.unwrap();
    assert_eq!((receipt.state.as_str(), receipt.attempts), ("completed", 2));
    assert!(matches!(
        db.get(pending.id).await?.state,
        crate::State::Accepted
    ));
    recovered.store.db.close().await?;
    let other = db.get(other).await?;
    let ready = db
        .submit(
            &format!("{employee}-ready"),
            other.recipient,
            Some(other.revision),
            Kind::Historic,
            job.window,
        )
        .await?;
    let busy = Store::connect(url).await?.try_worker(&job).await?;
    // Queue a whole page for the recipient currently held by a one-shot CLI session.
    sqlx::query("WITH jobs AS (INSERT INTO gwad.jobs(gateway_id,revision,peer_pin,kind,first_utc)
        SELECT gateway_id,revision,peer_pin,kind,first_utc FROM gwad.jobs CROSS JOIN generate_series(1,32) WHERE id=$1
        RETURNING id)
        INSERT INTO gwad.dispatch_receipts(job_id,number,employee,employee_label,issuance_id)
        SELECT j.id,1,o.employee,o.employee,o.issuance_id FROM jobs j CROSS JOIN gwad.operators o WHERE o.employee=$2")
        .bind(job.id).bind(&employee).execute(&mut db.db).await?;
    assert!(matches!(
        desk.accept_dispatch(ready.id, 0, &listeners).await?,
        Admission::Accepted(_)
    ));
    assert!(
        db.due_receipts(None, &[], true, false).await?.is_empty(),
        "an empty callback policy must leave other live routes alone"
    );
    crate::background::verify_busy_page(Store::connect(url).await?, other.gateway_id).await?;
    assert_eq!(
        desk.receipt(ready.id, 1).await?.unwrap().reason.as_deref(),
        Some("target_changed")
    );
    sqlx::query("UPDATE gwad.dispatch_receipts SET expires_at=clock_timestamp() WHERE employee=$1 AND state='queued'")
        .bind(&employee).execute(&mut db.db).await?;
    assert_eq!(
        db.due_receipts(None, &[], true, false).await?.len(),
        32,
        "an empty callback policy can still recover expired receipts"
    );
    sqlx::query("UPDATE gwad.dispatch_receipts SET state='stopped', reason='expired',next_eligible_at=NULL WHERE employee=$1 AND state='queued'")
        .bind(&employee).execute(&mut db.db).await?;
    busy.store.db.close().await?;
    Ok(())
}
