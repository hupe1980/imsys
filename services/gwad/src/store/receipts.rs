use super::{Result, Store};
use serde::Serialize;
use sqlx::{Connection, PgConnection, Row, postgres::PgRow};

#[derive(Debug, Serialize)]
pub struct Receipt {
    #[serde(rename = "order")]
    pub job: String,
    pub number: i32,
    pub employee: String,
    pub employee_id: String,
    pub state: String,
    pub attempts: i32,
    pub max_attempts: i32,
    pub accepted_at: i64,
    pub expires_at: i64,
    pub next_eligible_at: Option<i64>,
    pub reason: Option<String>,
    pub monitor: String,
    pub order_url: String,
}

impl Receipt {
    pub fn is_open(&self) -> bool {
        matches!(self.state.as_str(), "queued" | "running" | "retry_wait")
    }

    fn from_row(row: &PgRow) -> Result<Self> {
        let job: i64 = row.try_get("job_id")?;
        let number: i32 = row.try_get("number")?;
        let order_url = format!("/api/v1/orders/{job}");
        Ok(Self {
            job: job.to_string(),
            number,
            employee: row.try_get("employee_label")?,
            employee_id: row.try_get("employee")?,
            state: row.try_get("state")?,
            attempts: row.try_get("attempts")?,
            max_attempts: 3,
            accepted_at: row.try_get("accepted_at")?,
            expires_at: row.try_get("expires_at")?,
            next_eligible_at: row.try_get("next_eligible_at")?,
            reason: row.try_get("reason")?,
            monitor: format!("{order_url}/dispatches/{number}"),
            order_url,
        })
    }
}

#[derive(Debug)]
pub enum Admission {
    Accepted(Box<Receipt>),
    NotFound,
    Unauthorized,
    Forbidden,
    Conflict,
    Busy,
    Full,
}

// Fetch one extra history row so the desk can offer a stable "older receipts" link.
async fn read_receipts(
    db: &mut PgConnection,
    digest: &[u8],
    job: i64,
    first: i32,
    last: i32,
    require_dispatcher: bool,
) -> Result<Vec<Receipt>> {
    let rows = sqlx::query(
        "SELECT d.job_id, d.number, d.employee, d.employee_label, d.state, d.attempts, d.reason,
            floor(extract(epoch FROM d.accepted_at))::bigint AS accepted_at,
            floor(extract(epoch FROM d.expires_at))::bigint AS expires_at,
            floor(extract(epoch FROM d.next_eligible_at))::bigint AS next_eligible_at
         FROM gwad.dispatch_receipts d JOIN gwad.jobs j ON j.id=d.job_id
         JOIN gwad.gateways g ON g.id=j.gateway_id
         WHERE d.job_id=$1 AND d.number BETWEEN $2 AND $3
           AND EXISTS (SELECT FROM gwad.visible_recipients a WHERE a.digest=$4 AND a.recipient=g.recipient AND (NOT $5 OR a.writable))
         ORDER BY d.number DESC LIMIT 21",
    )
    .bind(job)
    .bind(first)
    .bind(last)
    .bind(digest)
    .bind(require_dispatcher)
    .fetch_all(db)
    .await?;
    rows.iter().map(Receipt::from_row).collect()
}

impl Store {
    pub async fn receipt(&mut self, id: i64, number: i32) -> Result<Option<Receipt>> {
        let credential = self
            .credential
            .as_deref()
            .ok_or("employee grant required")?;
        Ok(
            read_receipts(&mut self.db, credential, id, number, number, false)
                .await?
                .pop(),
        )
    }

    pub async fn receipt_history(&mut self, id: i64, before: Option<i32>) -> Result<Vec<Receipt>> {
        let credential = self
            .credential
            .as_deref()
            .ok_or("employee grant required")?;
        let last = before.map_or(i32::MAX, |number| number.saturating_sub(1));
        read_receipts(&mut self.db, credential, id, 1, last, false).await
    }

    pub async fn accept_dispatch(
        &mut self,
        id: i64,
        after: i32,
        listeners: &[String],
    ) -> Result<Admission> {
        let number = after
            .checked_add(1)
            .filter(|n| *n > 0)
            .ok_or("invalid receipt generation")?;
        let Some(credential) = self.credential.as_deref() else {
            return Ok(Admission::Unauthorized);
        };
        // Waiters use a shared job lock, so the database wakes all duplicate
        // requests together when the deciding transaction publishes its receipt.
        let mut waited = false;
        loop {
            if let Some(receipt) = read_receipts(&mut self.db, credential, id, number, number, true)
                .await?
                .pop()
            {
                return Ok(Admission::Accepted(Box::new(receipt)));
            }
            let mut tx = self.db.begin().await?;
            let admission = admit(&mut tx, credential, id, after, number, listeners).await;
            if matches!(admission, Ok(Some(Admission::Accepted(_)))) {
                tx.commit().await?;
            } else {
                tx.rollback().await?;
            }
            if let Some(outcome) = admission? {
                return Ok(outcome);
            }
            if waited {
                return Ok(Admission::Busy);
            }
            waited = true;
            match sqlx::query("SELECT FROM gwad.jobs WHERE id=$1 FOR SHARE")
                .bind(id)
                .execute(&mut self.db)
                .await
            {
                Ok(_) => {}
                Err(error)
                    if error
                        .as_database_error()
                        .is_some_and(|db| db.code().as_deref() == Some("55P03")) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

async fn admit(
    db: &mut PgConnection,
    credential: &[u8],
    id: i64,
    after: i32,
    number: i32,
    listeners: &[String],
) -> Result<Option<Admission>> {
    let grant = super::access::lock_grant(db, credential).await?;
    let Some(grant) = grant else {
        return Ok(Some(Admission::Unauthorized));
    };
    if !grant.try_get::<bool, _>("writable")? {
        return Ok(Some(Admission::Forbidden));
    }
    // An account causes one dispatch: the first, of a limit it placed. A person
    // decided on every other kind, and decides on every repetition.
    if !grant.try_get::<bool, _>("person")? {
        let own_limit: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM gwad.jobs WHERE id=$1 AND kind='limit' AND created_by=$2)",
        )
        .bind(id)
        .bind(grant.try_get::<&str, _>("employee")?)
        .fetch_one(&mut *db)
        .await?;
        if after != 0 || !own_limit {
            return Ok(Some(Admission::Forbidden));
        }
    }

    // Validate the scoped resource before reporting contention. The grant stays
    // locked until this transaction completes, including any assignment change.
    let state: Option<Option<String>> = sqlx::query_scalar(
        "WITH visible AS MATERIALIZED (
            SELECT j.id FROM gwad.jobs j JOIN gwad.gateways g ON g.id=j.gateway_id
            WHERE j.id=$1 AND EXISTS(SELECT FROM gwad.visible_recipients a
                WHERE a.recipient=g.recipient AND a.digest=$2)
         ), claimed AS (
            SELECT j.state FROM gwad.jobs j JOIN visible USING(id) FOR NO KEY UPDATE OF j SKIP LOCKED
         ) SELECT (SELECT state FROM claimed) FROM visible",
    )
    .bind(id)
    .bind(credential)
    .fetch_optional(&mut *db)
    .await?;
    let Some(state) = state else {
        return Ok(Some(Admission::NotFound));
    };
    let Some(state) = state else { return Ok(None) };
    if let Some(receipt) = read_receipts(db, credential, id, number, number, true)
        .await?
        .pop()
    {
        return Ok(Some(Admission::Accepted(Box::new(receipt))));
    }
    let previous = sqlx::query_as::<_, (i32, bool)>(
        "SELECT number, state IN ('queued','running','retry_wait') FROM gwad.dispatch_receipts
             WHERE job_id=$1 ORDER BY number DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    if state != "pending" || previous.unwrap_or((0, false)) != (after, false) {
        return Ok(Some(Admission::Conflict));
    }
    // Compare the immutable reviewed pin/revision against the current, bound route.
    let current = sqlx::query(
        "SELECT FROM gwad.jobs j JOIN gwad.gateways g ON g.id=j.gateway_id
             JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
             WHERE j.id=$1 AND j.revision=r.revision AND j.peer_pin=r.peer_pin AND r.active
               AND r.callback=ANY($2::text[]) FOR KEY SHARE OF g",
    )
    .bind(id)
    .bind(listeners)
    .fetch_optional(&mut *db)
    .await?;
    if current.is_none() {
        return Ok(Some(Admission::Conflict));
    }

    // This two-integer key is outside the recipient session-lock namespace.
    sqlx::query("SELECT pg_advisory_xact_lock(1196904772, 1)")
        .execute(&mut *db)
        .await?;
    let open: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM gwad.dispatch_receipts WHERE state IN ('queued','running','retry_wait')",
        )
        .fetch_one(&mut *db)
        .await?;
    if open >= 1000 {
        return Ok(Some(Admission::Full));
    }
    let inserted = sqlx::query(
        "INSERT INTO gwad.dispatch_receipts(job_id,number,employee,employee_label,issuance_id)
             SELECT $1,$2,o.employee,p.label,o.issuance_id FROM gwad.operators o JOIN gwad.credentials c USING(employee)
             JOIN gwad.principals p USING(employee)
             WHERE c.digest=$3 AND c.expires_at>clock_timestamp() AND o.expires_at>clock_timestamp()
             RETURNING job_id,number,employee,employee_label,state,attempts,reason,
                floor(extract(epoch FROM accepted_at))::bigint AS accepted_at,
                floor(extract(epoch FROM expires_at))::bigint AS expires_at,
                floor(extract(epoch FROM next_eligible_at))::bigint AS next_eligible_at",
    )
    .bind(id)
    .bind(number)
    .bind(credential)
    .fetch_optional(&mut *db)
    .await?;
    match inserted {
        Some(row) => Ok(Some(Admission::Accepted(Box::new(Receipt::from_row(
            &row,
        )?)))),
        None => Ok(Some(Admission::Unauthorized)),
    }
}
