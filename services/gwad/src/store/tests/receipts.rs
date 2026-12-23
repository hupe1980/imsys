use super::*;
use crate::store::{access::Operator, receipts::Admission};
use std::sync::Arc;
use tokio::{sync::Semaphore, task::JoinSet};

async fn employee(
    admin: &mut Store,
    name: &str,
    recipient: [u8; 9],
    writable: bool,
) -> Result<Operator> {
    let token = admin
        .grant(name, writable, Some(vec![recipient.to_vec()]))
        .await?;
    Ok(Store::authenticate(&mut admin.db, &token).await?.unwrap())
}

pub(super) async fn check(
    url: &str,
    key: &str,
    mut recipient: [u8; 9],
    window: ProfileWindow,
) -> Result<()> {
    recipient[4] = 3;
    let mut admin = Store::connect(url).await?;
    commission(
        &mut admin,
        recipient,
        [7; 32],
        &format!("{key}-receipt-route"),
    )
    .await?;
    let job = admin
        .submit(
            &format!("{key}-receipt"),
            recipient,
            Some(1),
            Kind::Historic,
            window,
        )
        .await?;
    let one = employee(&mut admin, &format!("{key}-a"), recipient, true).await?;
    let two = employee(&mut admin, &format!("{key}-b"), recipient, true).await?;
    let mut desk = Store::connect(url).await?.acting_as(&one);
    let listeners = vec!["127.0.0.1:7100".to_owned()];
    assert!(matches!(
        desk.accept_dispatch(job.id, 0, &[]).await?,
        Admission::Conflict
    ));
    assert!(matches!(
        desk.accept_dispatch(job.id, 4, &listeners).await?,
        Admission::Conflict
    ));
    assert!(
        desk.accept_dispatch(job.id, i32::MAX, &listeners)
            .await
            .is_err()
    );

    // A worker advancing the recipient clock must coexist with another job's
    // reviewed submission and admission, even when all three use the same gateway.
    let mut clock_write = admin.db.begin().await?;
    sqlx::query("UPDATE gwad.gateways SET last_second=1 WHERE id=$1")
        .bind(job.gateway_id)
        .execute(&mut *clock_write)
        .await?;
    let simultaneous = desk
        .submit(
            &format!("{key}-clock-overlap"),
            recipient,
            Some(1),
            Kind::Historic,
            window,
        )
        .await?;
    assert!(matches!(
        desk.accept_dispatch(simultaneous.id, 0, &listeners).await?,
        Admission::Accepted(_)
    ));
    clock_write.rollback().await?;
    sqlx::query("UPDATE gwad.dispatch_receipts SET state='stopped',reason='expired',next_eligible_at=NULL WHERE job_id=$1")
        .bind(simultaneous.id)
        .execute(&mut admin.db)
        .await?;

    // While the worker owns the job, a new decision has a bounded retry path.
    // Once released, the concurrent replays below can admit the same decision.
    let mut worker_write = admin.db.begin().await?;
    sqlx::query("SELECT FROM gwad.jobs WHERE id=$1 FOR UPDATE")
        .bind(job.id)
        .execute(&mut *worker_write)
        .await?;
    assert!(matches!(
        desk.accept_dispatch(job.id, 0, &listeners).await?,
        Admission::Busy
    ));
    worker_write.rollback().await?;

    let mut race = JoinSet::new();
    let connections = Arc::new(Semaphore::new(20));
    for i in 0..100 {
        let operator = if i % 2 == 0 { one.clone() } else { two.clone() };
        let url = url.to_owned();
        let endpoints = listeners.clone();
        let slots = Arc::clone(&connections);
        race.spawn(async move {
            let _slot = slots.acquire().await?;
            let mut desk = Store::connect(&url).await?.acting_as(&operator);
            desk.accept_dispatch(job.id, 0, &endpoints).await
        });
    }
    let mut author = None;
    while let Some(reply) = race.join_next().await {
        let Admission::Accepted(receipt) =
            reply?.map_err(|e| format!("concurrent receipt replay: {e}"))?
        else {
            panic!("all replays must resolve")
        };
        assert_eq!(
            (receipt.number, receipt.attempts, receipt.state.as_str()),
            (1, 0, "queued")
        );
        assert_eq!(
            author.get_or_insert(receipt.employee.clone()),
            &receipt.employee
        );
    }
    assert!(matches!(
        desk.accept_dispatch(job.id, 1, &listeners).await?,
        Admission::Conflict
    ));
    let viewer = employee(&mut admin, &format!("{key}-viewer"), recipient, false).await?;
    let mut viewer = Store::connect(url).await?.acting_as(&viewer);
    assert_eq!(
        viewer.receipt(job.id, 1).await?.unwrap().employee,
        author.clone().unwrap()
    );
    assert!(matches!(
        viewer.accept_dispatch(job.id, 0, &listeners).await?,
        Admission::Forbidden
    ));
    let mut elsewhere = recipient;
    elsewhere[4] = 4;
    let outsider = employee(&mut admin, &format!("{key}-outsider"), elsewhere, true).await?;
    let mut outsider = Store::connect(url).await?.acting_as(&outsider);
    assert!(outsider.receipt(job.id, 1).await?.is_none());
    assert!(outsider.receipt_history(job.id, None).await?.is_empty());
    assert!(matches!(
        outsider.accept_dispatch(job.id, 0, &listeners).await?,
        Admission::NotFound
    ));

    let author = author.unwrap();
    let issuance: i64 =
        sqlx::query_scalar("SELECT issuance_id FROM gwad.dispatch_receipts WHERE job_id=$1")
            .bind(job.id)
            .fetch_one(&mut admin.db)
            .await?;
    // A grant change waits for an in-progress reservation, then fences every subsequent attempt.
    let mut revoker = Store::connect(url).await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut revoker.db)
        .await?;
    let mut tx = admin.db.begin().await?;
    assert!(access::authorize_issuance(&mut tx, &author, issuance, job.gateway_id, false).await?);
    let employee_id = author.clone();
    let revoked = tokio::spawn(async move { revoker.revoke(&employee_id).await });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT cardinality(pg_blocking_pids($1))>0")
                .bind(pid)
                .fetch_one(&mut viewer.db)
                .await?;
            if waiting {
                return Result::Ok(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    tx.commit().await?;
    revoked.await??;
    // Check re-creation after deletion and then rotation of that replacement grant.
    for _ in 0..2 {
        employee(&mut admin, &author, recipient, true).await?;
        let mut tx = admin.db.begin().await?;
        assert!(
            !access::authorize_issuance(&mut tx, &author, issuance, job.gateway_id, false).await?
        );
        tx.commit().await?;
    }
    let reviewer = employee(&mut admin, &format!("{key}-review"), recipient, true).await?;
    let mut desk = Store::connect(url).await?.acting_as(&reviewer);
    assert!(viewer.receipt(job.id, 1).await?.is_some());

    // Two distinct jobs race for the final place. Replay still succeeds at capacity.
    let filler = format!("{key}-capacity");
    sqlx::query("INSERT INTO gwad.principals(employee,label) VALUES($1,$1)")
        .bind(&filler)
        .execute(&mut admin.db)
        .await?;
    sqlx::query(
        "WITH jobs AS (
            INSERT INTO gwad.jobs(gateway_id,revision,peer_pin,kind,first_utc,created_by)
            SELECT j.gateway_id,j.revision,j.peer_pin,j.kind,j.first_utc,$2 FROM gwad.jobs j,
              generate_series(1, 999-(SELECT count(*) FROM gwad.dispatch_receipts
                WHERE state IN ('queued','running','retry_wait'))) WHERE j.id=$1 RETURNING id)
         INSERT INTO gwad.dispatch_receipts(job_id,number,employee,employee_label,issuance_id)
         SELECT id,1,$2,$2,$3 FROM jobs",
    )
    .bind(job.id)
    .bind(&filler)
    .bind(issuance)
    .execute(&mut admin.db)
    .await?;
    let left = admin
        .submit(
            &format!("{key}-cap-a"),
            recipient,
            Some(1),
            Kind::Historic,
            window,
        )
        .await?;
    let right = admin
        .submit(
            &format!("{key}-cap-b"),
            recipient,
            Some(1),
            Kind::Historic,
            window,
        )
        .await?;
    let mut second_desk = Store::connect(url).await?.acting_as(&reviewer);
    let (left, right) = tokio::join!(
        desk.accept_dispatch(left.id, 0, &listeners),
        second_desk.accept_dispatch(right.id, 0, &listeners)
    );
    assert!(matches!(
        (left?, right?),
        (Admission::Accepted(_), Admission::Full) | (Admission::Full, Admission::Accepted(_))
    ));
    assert!(matches!(
        desk.accept_dispatch(job.id, 0, &[]).await?,
        Admission::Accepted(_)
    ));
    sqlx::query("DELETE FROM gwad.dispatch_receipts WHERE employee=$1")
        .bind(&filler)
        .execute(&mut admin.db)
        .await?;
    sqlx::query("DELETE FROM gwad.jobs WHERE created_by=$1")
        .bind(&filler)
        .execute(&mut admin.db)
        .await?;

    // Keep closed generations inspectable and replayable after another decision is accepted.
    sqlx::query("UPDATE gwad.dispatch_receipts SET state='stopped', reason='authority_changed', next_eligible_at=NULL WHERE job_id=$1")
        .bind(job.id).execute(&mut admin.db).await?;
    let Admission::Accepted(new) = desk.accept_dispatch(job.id, 1, &listeners).await? else {
        panic!("reviewed retry must create a successor receipt")
    };
    assert_eq!(new.number, 2);
    let Admission::Accepted(old) = desk.accept_dispatch(job.id, 0, &[]).await? else {
        panic!("old review must replay")
    };
    assert_eq!(
        (old.number, old.employee, old.state.as_str()),
        (1, author, "stopped")
    );
    assert_eq!(viewer.receipt_history(job.id, Some(2)).await?.len(), 1);
    for after in 2..23 {
        sqlx::query("UPDATE gwad.dispatch_receipts SET state='stopped', reason='expired', next_eligible_at=NULL WHERE job_id=$1 AND number=$2")
            .bind(job.id).bind(after).execute(&mut admin.db).await?;
        let Admission::Accepted(receipt) = desk.accept_dispatch(job.id, after, &listeners).await?
        else {
            panic!("a newly reviewed decision must receive its own generation")
        };
        assert_eq!(receipt.number, after + 1);
    }
    let latest = viewer.receipt_history(job.id, None).await?;
    assert_eq!(latest.len(), 21);
    assert_eq!((latest[0].number, latest[19].number), (23, 4));
    let older = viewer
        .receipt_history(job.id, Some(latest[19].number))
        .await?;
    assert_eq!(
        older.iter().map(|r| r.number).collect::<Vec<_>>(),
        [3, 2, 1]
    );
    admin.revoke(&reviewer.employee).await?;
    assert!(matches!(
        desk.accept_dispatch(job.id, 0, &listeners).await?,
        Admission::Unauthorized
    ));
    // Leave no active work for subsequent database contract cases.
    sqlx::query("UPDATE gwad.dispatch_receipts SET state='stopped', reason='authority_changed', next_eligible_at=NULL WHERE employee=$1 AND state='queued'")
        .bind(&reviewer.employee).execute(&mut admin.db).await?;
    Ok(())
}

/// A grant for an employee whose receipt a worker is claiming must wait for the
/// claim, not deadlock with it: the claim locks the operator, then records the
/// attempt (a key-share lock on the principal), while a grant locks the
/// principal, then the operator. Both must take the principal first.
pub(super) async fn grant_waits_for_claim(
    url: &str,
    key: &str,
    mut recipient: [u8; 9],
) -> Result<()> {
    recipient[4] = 4;
    let mut admin = Store::connect(url).await?;
    commission(
        &mut admin,
        recipient,
        [8; 32],
        &format!("{key}-claim-route"),
    )
    .await?;
    let employee = format!("{key}-claimer");
    admin
        .grant(&employee, true, Some(vec![recipient.to_vec()]))
        .await?;
    let (gateway, issuance): (i64, i64) = sqlx::query_as(
        "SELECT g.id, o.issuance_id FROM gwad.gateways g, gwad.operators o
         WHERE g.recipient=$1 AND o.employee=$2",
    )
    .bind(recipient.as_slice())
    .bind(&employee)
    .fetch_one(&mut admin.db)
    .await?;

    let mut worker = Store::connect(url).await?;
    let mut claim = worker.db.begin().await?;
    assert!(access::authorize_issuance(&mut claim, &employee, issuance, gateway, false).await?);
    let regrant = tokio::spawn({
        let (url, employee) = (url.to_owned(), employee.clone());
        async move {
            Store::connect(&url)
                .await?
                .grant(&employee, false, Some(vec![recipient.to_vec()]))
                .await
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    // What INSERT INTO dispatch_attempts takes through its foreign key.
    sqlx::query("SELECT FROM gwad.principals WHERE employee=$1 FOR KEY SHARE")
        .bind(&employee)
        .execute(&mut *claim)
        .await?;
    claim.commit().await?;
    regrant.await.map_err(|e| e.to_string())??;
    Ok(())
}
