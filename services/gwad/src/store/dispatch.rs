//! Receipt execution under the same physical recipient lock as one-shot orders and rollover.
use super::{Result, Store, Worker, access, limit};
use sqlx::{Connection, PgConnection, Postgres, Row, Transaction};
use std::{io, time::Duration};

pub(crate) struct Candidate {
    pub job: i64,
    pub number: i32,
    pub gateway: i64,
    pub due: String,
}

impl Store {
    /// Due receipts after `cursor`; with `limits_only`, those of limit orders.
    pub(crate) async fn due_receipts(
        &mut self,
        cursor: Option<(&str, i64, i32)>,
        active: &[i64],
        housekeeping_only: bool,
        limits_only: bool,
    ) -> Result<Vec<Candidate>> {
        let (time, job, number) = cursor.unwrap_or(("-infinity", 0, 0));
        let rows = sqlx::query(
            "SELECT d.job_id,d.number,j.gateway_id,d.next_eligible_at::text AS due
            FROM gwad.dispatch_receipts d JOIN gwad.jobs j ON j.id=d.job_id
            WHERE d.state IN ('queued','running','retry_wait') AND d.next_eligible_at <= statement_timestamp()
            AND (d.next_eligible_at,d.job_id,d.number)>($1::text::timestamptz,$2,$3)
            AND NOT (j.gateway_id = ANY($4)) AND (NOT $6 OR j.kind='limit')
            AND (NOT $5 OR d.expires_at<=statement_timestamp() OR j.state<>'pending' OR NOT EXISTS (
                SELECT FROM gwad.gateways g JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
                WHERE g.id=j.gateway_id AND r.active AND r.revision=j.revision AND r.peer_pin=j.peer_pin))
            ORDER BY d.next_eligible_at,d.job_id,d.number LIMIT 32",
        )
        .bind(time)
        .bind(job)
        .bind(number)
        .bind(active)
        .bind(housekeeping_only)
        .bind(limits_only)
        .fetch_all(&mut self.db)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(Candidate {
                    job: row.try_get("job_id")?,
                    number: row.try_get("number")?,
                    gateway: row.try_get("gateway_id")?,
                    due: row.try_get("due")?,
                })
            })
            .collect()
    }

    pub(crate) async fn lock_candidate(&mut self, candidate: &Candidate) -> Result<bool> {
        Ok(sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(candidate.gateway)
            .fetch_one(&mut self.db)
            .await?)
    }

    pub(crate) fn receipt_worker(self, candidate: &Candidate) -> Worker {
        Worker {
            store: self,
            id: candidate.job,
            gateway_id: candidate.gateway,
            attempt: None,
            receipt: Some(candidate.number),
        }
    }
}

pub(super) async fn open_receipt(db: &mut PgConnection, id: i64) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM gwad.dispatch_receipts WHERE job_id=$1
        AND state IN ('queued','running','retry_wait'))",
    )
    .bind(id)
    .fetch_one(db)
    .await?)
}

pub(super) async fn close_external(
    tx: &mut Transaction<'_, Postgres>,
    id: i64,
    reason: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE gwad.dispatch_receipts SET state='closed',reason=$2,next_eligible_at=NULL
        WHERE job_id=$1 AND state IN ('queued','running','retry_wait')",
    )
    .bind(id)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

impl Worker {
    pub(crate) async fn ensure_one_shot_available(&mut self) -> Result<()> {
        if open_receipt(&mut self.store.db, self.id).await? {
            return Err("an operator dispatch receipt is active for this job".into());
        }
        Ok(())
    }

    pub(crate) async fn guard_exchange<T>(
        &mut self,
        exchange: impl Future<Output = io::Result<T>>,
    ) -> Result<io::Result<T>> {
        tokio::pin!(exchange);
        loop {
            tokio::select! {
                outcome=&mut exchange => return Ok(outcome),
                _=tokio::time::sleep(Duration::from_secs(1)) => {
                    // A failed ping drops the in-flight callback registration and its network future.
                    tokio::time::timeout(Duration::from_secs(2), self.store.db.ping()).await??;
                }
            }
        }
    }

    /// After obtaining the recipient lock, reconcile abandoned work or authorize one fresh reservation.
    pub(crate) async fn claim(&mut self, target_available: bool, now: i64) -> Result<Option<i64>> {
        let number = self.receipt.ok_or("missing dispatch receipt")?;
        let mut tx = self.store.db.begin().await?;
        let row = sqlx::query(
            "SELECT d.state,d.employee,d.employee_label,d.issuance_id,d.attempts,j.state AS job_state,
            j.kind='limit' AND j.created_by=d.employee AS own_limit,
            (d.expires_at <= clock_timestamp()) AS expired, (j.revision=g.current_revision AND r.active AND r.peer_pin=j.peer_pin) AS current_target,
            g.last_second FROM gwad.jobs j JOIN gwad.dispatch_receipts d ON d.job_id=j.id
            JOIN gwad.gateways g ON g.id=j.gateway_id JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
            WHERE j.id=$1 AND d.number=$2 AND d.state IN ('queued','running','retry_wait')
            AND d.next_eligible_at<=clock_timestamp() FOR UPDATE OF j,d",
        )
        .bind(self.id)
        .bind(number)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(row) = row else { return Ok(None) };
        let employee: &str = row.try_get("employee")?;
        let grant = access::authorize_issuance(
            &mut tx,
            employee,
            row.try_get("issuance_id")?,
            self.gateway_id,
            row.try_get("own_limit")?,
        )
        .await?;
        let attempts: i32 = row.try_get("attempts")?;
        let turn = limit::turn(&mut tx, self.id, number).await?;
        let reason = match row.try_get::<&str, _>("job_state")? {
            "superseded" => Some(("closed", "superseded")),
            "accepted" | "completed" | "failed" => Some(("closed", "external_completion")),
            _ if row.try_get("expired")? => Some(("stopped", "expired")),
            _ if attempts >= 3 => Some(("stopped", "attempts_exhausted")),
            _ if !grant => Some(("stopped", "authority_changed")),
            _ if !target_available || !row.try_get::<bool, _>("current_target")? => {
                Some(("stopped", "target_changed"))
            }
            _ if turn == limit::Turn::Over => Some(("stopped", "overtaken")),
            _ => None,
        };
        if let Some((state, reason)) = reason {
            sqlx::query(
                "UPDATE gwad.dispatch_receipts SET state=$3, reason=$4, next_eligible_at=NULL
                WHERE job_id=$1 AND number=$2",
            )
            .bind(self.id)
            .bind(number)
            .bind(state)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
            if state == "stopped" {
                limit::undelivered(&mut tx, self.id).await?;
            }
        } else if row.try_get::<&str, _>("state")? == "running" {
            // Reacquiring the advisory lock proves the previous owner is gone. Delivery remains unknown.
            sqlx::query(
                "UPDATE gwad.dispatch_receipts d SET state='retry_wait',reason='delivery_unknown',
                next_eligible_at=LEAST(d.expires_at,a.reserved_at+CASE WHEN d.attempts=1 THEN interval '5s' ELSE interval '30s' END)
                FROM gwad.dispatch_attempts a WHERE d.job_id=$1 AND d.number=$2 AND
                (a.job_id,a.receipt_number,a.wakeup_utc)=(d.job_id,d.number,d.last_wakeup)",
            )
            .bind(self.id)
            .bind(number)
            .execute(&mut *tx)
            .await?;
        } else if turn == limit::Turn::Wait
            || row
                .try_get::<Option<i64>, _>("last_second")?
                .is_some_and(|last| last >= now)
        {
            // An equal or regressed clock must never manufacture a timestamp or occupy an exchange slot.
            sqlx::query(
                "UPDATE gwad.dispatch_receipts SET next_eligible_at=LEAST(expires_at,clock_timestamp()+interval '1s')
                WHERE job_id=$1 AND number=$2",
            )
            .bind(self.id)
            .bind(number)
            .execute(&mut *tx)
            .await?;
        } else {
            // Evaluate the database deadline again after acquiring the grant lock.
            let admitted = sqlx::query(
                "UPDATE gwad.dispatch_receipts SET state='running',reason=NULL,attempts=attempts+1,
                last_wakeup=$3,next_eligible_at=clock_timestamp() WHERE job_id=$1 AND number=$2 AND expires_at>clock_timestamp()
                AND EXISTS (SELECT FROM gwad.operators o WHERE o.issuance_id=gwad.dispatch_receipts.issuance_id AND o.expires_at>clock_timestamp())",
            )
            .bind(self.id)
            .bind(number)
            .bind(now)
            .execute(&mut *tx)
            .await?;
            if admitted.rows_affected() == 0 {
                return Ok(None);
            }
            sqlx::query("UPDATE gwad.gateways SET last_second=$2 WHERE id=$1")
                .bind(self.gateway_id)
                .bind(now)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO gwad.dispatch_attempts(job_id,wakeup_utc,employee,receipt_number,employee_label)
                VALUES($1,$2,$3,$4,$5)",
            )
            .bind(self.id)
            .bind(now)
            .bind(employee)
            .bind(number)
            .bind(row.try_get::<&str,_>("employee_label")?)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            self.attempt = Some(now);
            return Ok(Some(now));
        }
        tx.commit().await?;
        Ok(None)
    }

    /// End a failed attempt. An answer the desk cannot use (`invalid_answer`)
    /// stops the receipt, since the gateway would repeat it; anything else retries.
    pub(crate) async fn failed_attempt(&mut self, invalid_answer: bool) -> Result<()> {
        let number = self.receipt.ok_or("missing dispatch receipt")?;
        let timestamp = self.attempt.ok_or("missing dispatch reservation")?;
        let mut tx = self.store.db.begin().await?;
        // The order before its receipt, as every other writer locks them.
        sqlx::query("SELECT FROM gwad.jobs WHERE id=$1 FOR UPDATE")
            .bind(self.id)
            .execute(&mut *tx)
            .await?;
        let state: Option<String> = sqlx::query_scalar(
            "UPDATE gwad.dispatch_receipts SET
            state=CASE WHEN $4 OR attempts>=3 OR expires_at<=statement_timestamp() THEN 'stopped' ELSE 'retry_wait' END,
            reason=CASE WHEN $4 THEN 'invalid_answer' WHEN attempts>=3 THEN 'attempts_exhausted' WHEN expires_at<=statement_timestamp() THEN 'expired' ELSE 'transport_unavailable' END,
            next_eligible_at=CASE WHEN NOT $4 AND attempts<3 AND expires_at>statement_timestamp() THEN
                LEAST(expires_at,statement_timestamp()+CASE WHEN attempts=1 THEN interval '5s' ELSE interval '30s' END) END
            WHERE job_id=$1 AND number=$2 AND last_wakeup=$3 AND state='running' RETURNING state",
        )
        .bind(self.id)
        .bind(number)
        .bind(timestamp)
        .bind(invalid_answer)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(state) = state else {
            return Err("dispatch reservation no longer owns the receipt".into());
        };
        if state == "stopped" {
            limit::undelivered(&mut tx, self.id).await?;
        }
        tx.commit().await?;
        self.attempt = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::test_worker;
