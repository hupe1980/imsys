use super::{Result, Store};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{Connection, PgConnection, Row};

#[derive(Clone)]
pub struct Operator {
    pub employee: String,
    pub writable: bool,
    pub label: String,
    pub has_scope: bool,
    /// A platform's account: it reads and places orders. Only its own limits
    /// are dispatched without a person.
    pub account: bool,
    digest: Vec<u8>,
}

impl Store {
    pub async fn grant(
        &mut self,
        employee: &str,
        writable: bool,
        recipients: Option<Vec<Vec<u8>>>,
    ) -> Result<String> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| "could not generate credential")?;
        let credential = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let mut tx = self.db.begin().await?;
        if let Err(e) =
            super::identity::replace_grant(&mut tx, employee, employee, None, writable, recipients)
                .await
        {
            tx.rollback().await?;
            return Err(e);
        }
        sqlx::query("INSERT INTO gwad.credentials(digest,employee,workforce) VALUES($1,$2,false)")
            .bind(Sha256::digest(credential.as_bytes()).as_slice())
            .bind(employee)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(credential)
    }
    pub async fn revoke(&mut self, employee: &str) -> Result<()> {
        // A local revoke that overlaps promotion must recheck the binding after
        // waiting for its new owner. Only a still-local principal can be revoked
        // here; accounts are revoked with `gwad account revoke`.
        sqlx::query(
            "WITH local AS MATERIALIZED (
                SELECT employee FROM gwad.principals WHERE employee=$1 AND issuer IS NULL AND kind='employee' FOR UPDATE
             ) DELETE FROM gwad.operators o USING local WHERE o.employee=local.employee",
        )
        .bind(employee)
        .execute(&mut self.db)
        .await?;
        Ok(())
    }
    pub async fn authenticate(
        db: &mut sqlx::PgConnection,
        credential: &str,
    ) -> Result<Option<Operator>> {
        authenticate(db, credential, None).await
    }

    pub async fn authenticate_session(
        db: &mut PgConnection,
        credential: &str,
        issuer: &str,
    ) -> Result<Option<Operator>> {
        authenticate(db, credential, Some(issuer)).await
    }

    pub async fn attempts(&mut self, id: i64) -> Result<Vec<serde_json::Value>> {
        let rows = sqlx::query(
            "SELECT d.employee,d.employee_label,d.wakeup_utc,d.receipt_number FROM gwad.dispatch_attempts d
             JOIN gwad.jobs j ON j.id=d.job_id JOIN gwad.gateways g ON g.id=j.gateway_id
             WHERE d.job_id=$1 AND ($2::bytea IS NULL OR EXISTS(SELECT FROM gwad.visible_recipients a
                 WHERE a.digest=$2 AND a.recipient=g.recipient)) ORDER BY d.wakeup_utc DESC LIMIT 20",
        )
        .bind(id)
        .bind(self.credential.as_deref())
        .fetch_all(&mut self.db)
        .await?;
        rows.into_iter()
            .map(|row| {
                let id: String = row.try_get("employee")?;
                let employee: String = row.try_get("employee_label")?;
                let utc: i64 = row.try_get("wakeup_utc")?;
                let number: Option<i32> = row.try_get("receipt_number")?;
                Ok(serde_json::json!({ "employeeId": id, "employee": employee, "utc": utc, "receipt": number }))
            })
            .collect()
    }
    pub fn acting_as(mut self, operator: &Operator) -> Self {
        self.actor.clone_from(&operator.employee);
        self.credential = Some(operator.digest.clone());
        self
    }
}

async fn authenticate(
    db: &mut PgConnection,
    secret: &str,
    issuer: Option<&str>,
) -> Result<Option<Operator>> {
    let digest = Sha256::digest(secret.as_bytes()).to_vec();
    let row = sqlx::query("SELECT o.employee,p.label,o.writable,p.kind='service_account' AS account,
        o.all_gateways OR EXISTS(SELECT FROM gwad.assignments a WHERE a.employee=o.employee) AS has_scope
        FROM gwad.credentials c JOIN gwad.operators o USING(employee) JOIN gwad.principals p USING(employee)
        WHERE c.digest=$1 AND c.workforce=($2::text IS NOT NULL) AND p.issuer IS NOT DISTINCT FROM $2 AND c.expires_at>clock_timestamp() AND o.expires_at>clock_timestamp()")
        .bind(&digest).bind(issuer).fetch_optional(db).await?;
    row.map(|row| {
        Ok(Operator {
            employee: row.try_get("employee")?,
            label: row.try_get("label")?,
            writable: row.try_get("writable")?,
            has_scope: row.try_get("has_scope")?,
            account: row.try_get("account")?,
            digest,
        })
    })
    .transpose()
}

// Keep the credential and grant live until the write commits. Logout deletes the
// credential; offboarding deletes the grant and cascades to its credentials.
pub(super) async fn lock_grant(db: &mut PgConnection, digest: &[u8]) -> Result<Option<PgRow>> {
    // Administrative rename, replacement and disable acquire the principal first.
    sqlx::query(
        "SELECT p.employee FROM gwad.principals p JOIN gwad.credentials c USING(employee)
        WHERE c.digest=$1 FOR SHARE OF p",
    )
    .bind(digest)
    .fetch_optional(&mut *db)
    .await?;
    Ok(sqlx::query(
        "SELECT o.employee,o.writable,o.issuance_id,p.label,p.kind='employee' AS person FROM gwad.operators o
        JOIN gwad.credentials c USING(employee) JOIN gwad.principals p USING(employee)
        WHERE c.digest=$1 AND c.expires_at>clock_timestamp() AND o.expires_at>clock_timestamp()
        FOR SHARE OF o,c",
    )
    .bind(digest)
    .fetch_optional(db)
    .await?)
}

/// Order a reservation against changes to the original employee's grant. An
/// account's grant covers only a limit it placed itself (`own_limit`).
pub(super) async fn authorize_issuance(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    employee: &str,
    issuance_id: i64,
    gateway: i64,
    own_limit: bool,
) -> Result<bool> {
    // Principal before operator, like every grant change: the claim later records
    // its attempt, whose foreign key share-locks the principal. Taking it last
    // would deadlock with a grant that holds the principal and waits for the operator.
    sqlx::query("SELECT FROM gwad.principals WHERE employee=$1 FOR SHARE")
        .bind(employee)
        .execute(&mut **tx)
        .await?;
    Ok(sqlx::query(
        "SELECT FROM gwad.operators o JOIN gwad.gateways g ON g.id=$3
         JOIN gwad.principals p ON p.employee=o.employee AND (p.kind='employee' OR $4)
         WHERE o.employee=$1 AND o.issuance_id=$2 AND o.writable AND o.expires_at>clock_timestamp()
         AND (o.all_gateways OR EXISTS(SELECT FROM gwad.assignments a
             WHERE a.employee=o.employee AND a.recipient=g.recipient)) FOR SHARE OF o",
    )
    .bind(employee)
    .bind(issuance_id)
    .bind(gateway)
    .bind(own_limit)
    .fetch_optional(&mut **tx)
    .await?
    .is_some())
}

/// Order each mutation against revocation/rotation without keeping a grant locked during network I/O.
/// A decision (dispatch, supersede) needs a person; an account may only place
/// orders, and `receipts::admit` lets its own limits through.
pub(super) async fn authorize_write(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    credential: Option<&[u8]>,
    gateway: i64,
    decision: bool,
) -> Result<String> {
    let Some(digest) = credential else {
        return Ok("local-cli".into());
    };
    let grant = lock_grant(tx, digest)
        .await?
        .ok_or("unknown gateway recipient")?;
    let visible: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM gwad.visible_recipients a
        JOIN gwad.gateways g ON g.recipient=a.recipient WHERE a.digest=$1 AND g.id=$2)",
    )
    .bind(digest)
    .bind(gateway)
    .fetch_one(&mut **tx)
    .await?;
    if !visible || !grant.try_get::<bool, _>("writable")? {
        return Err("unknown gateway recipient".into());
    }
    if decision && !grant.try_get::<bool, _>("person")? {
        return Err("dispatch and supersede stay with people".into());
    }
    Ok(grant.try_get("label")?)
}
