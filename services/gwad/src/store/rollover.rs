use super::{Job, Result, Store};
use sqlx::{Connection, Postgres, Row, Transaction};

impl Store {
    pub async fn supersede(&mut self, id: i64, revision: i64, reason: &str) -> Result<Job> {
        if reason.trim().is_empty() || reason.len() > 256 || reason.chars().any(char::is_control) {
            return Err(
                "reason must be nonblank, at most 256 UTF-8 bytes, without control characters"
                    .into(),
            );
        }
        let mut tx = self.db.begin().await?;
        let successor = match replace_pending(
            &mut tx,
            id,
            revision,
            reason,
            &self.actor,
            self.credential.as_deref(),
        )
        .await
        {
            Ok(child) => child,
            Err(error) => {
                tx.rollback().await?;
                return Err(error);
            }
        };
        tx.commit().await?;
        self.get(successor).await
    }
}

pub(super) async fn replace_pending(
    tx: &mut Transaction<'_, Postgres>,
    id: i64,
    revision: i64,
    reason: &str,
    actor: &str,
    credential: Option<&[u8]>,
) -> Result<i64> {
    // Match the credential-before-job lock order used by dispatch and submission.
    // A job's recipient never changes after enqueue.
    let gateway = sqlx::query_scalar("SELECT gateway_id FROM gwad.jobs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or("unknown GWA job ID")?;
    let label = super::access::authorize_write(tx, credential, gateway, true).await?;
    let original = sqlx::query(
        "SELECT state, revision, successor_id, rollover_reason
         FROM gwad.jobs WHERE id = $1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or("unknown GWA job ID")?;
    match original.try_get::<&str, _>("state")? {
        "pending" => {
            if original.try_get::<i64, _>("revision")? == revision {
                return Err("replacement revision matches the original revision".into());
            }
            // This transaction lock conflicts with the worker's session lock.
            let available: bool = sqlx::query_scalar("SELECT pg_try_advisory_xact_lock($1)")
                .bind(gateway)
                .fetch_one(&mut **tx)
                .await?;
            if !available {
                return Err("another GWA worker is active for this recipient".into());
            }
            let child: Option<i64> = sqlx::query_scalar(
                "INSERT INTO gwad.jobs(gateway_id,revision,peer_pin,kind,first_utc,created_by,created_label,
                                        client_reference,metering_point,erased_at)
                 SELECT g.id,r.revision,r.peer_pin,j.kind,j.first_utc,$3,$4,j.client_reference,j.metering_point,j.erased_at
                 FROM gwad.jobs j
                 JOIN gwad.gateways g ON g.id=j.gateway_id
                 JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
                 WHERE j.id=$1 AND r.revision=$2 AND r.active AND r.tr_edition='2.0' RETURNING id",
            )
            .bind(id)
            .bind(revision)
            .bind(actor)
            .bind(&label)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(child) = child else {
                super::inventory::require_wan_api(tx, gateway).await?;
                return Err(
                    "gateway retired or replacement revision changed; review the current target"
                        .into(),
                );
            };
            super::limit::inherit(tx, id, child).await?;
            sqlx::query(
                "UPDATE gwad.jobs SET state = 'superseded', settled_at = clock_timestamp(), successor_id = $2, rollover_reason = $3,replaced_by=$4,replaced_label=$5
                 WHERE id = $1",
            )
            .bind(id)
            .bind(child)
            .bind(reason)
            .bind(actor)
            .bind(&label)
            .execute(&mut **tx)
            .await?;
            super::dispatch::close_external(tx, id, "superseded").await?;
            crate::events::store::order_outcome(
                tx,
                id,
                crate::events::store::Outcome::Superseded {
                    successor: child,
                    reason,
                },
                Some(actor),
            )
            .await?;
            Ok(child)
        }
        "superseded" => {
            let child = original.try_get::<i64, _>("successor_id")?;
            let same_revision: bool =
                sqlx::query_scalar("SELECT revision = $2 FROM gwad.jobs WHERE id = $1")
                    .bind(child)
                    .bind(revision)
                    .fetch_one(&mut **tx)
                    .await?;
            if !same_revision || original.try_get::<&str, _>("rollover_reason")? != reason {
                return Err("job already superseded with a different revision or reason".into());
            }
            Ok(child)
        }
        _ => Err("only a pending job can be superseded".into()),
    }
}
