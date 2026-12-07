//! Workforce bindings, one-time login attempts and revocable desk sessions.
use super::{Result, Store};
use sha2::{Digest, Sha256};
use sqlx::{Connection, Postgres, Transaction};

pub struct LoginAttempt {
    pub nonce: String,
    pub verifier: String,
    pub destination: String,
}

pub(super) fn valid_label(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

pub(super) fn valid_binding(issuer: &str, subject: &str) -> bool {
    url::Url::parse(issuer).is_ok_and(|u| {
        u.scheme() == "https"
            && u.host_str().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
    }) && issuer.starts_with("https://")
        && issuer.len() <= 2048
        && !issuer.chars().any(char::is_whitespace)
        && !issuer.chars().any(char::is_control)
        && !subject.is_empty()
        && subject.len() <= 255
        && subject.is_ascii()
        && !subject.chars().any(char::is_control)
}

pub(super) async fn replace_grant(
    tx: &mut Transaction<'_, Postgres>,
    employee: &str,
    label: &str,
    binding: Option<(&str, &str)>,
    writable: bool,
    recipients: Option<Vec<Vec<u8>>>,
) -> Result<()> {
    if employee == "local-cli"
        || !(1..=64).contains(&employee.len())
        || !employee
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._-".contains(&b))
    {
        return Err("invalid employee ID".into());
    }
    if !valid_label(label) {
        return Err("employee label needs 1–128 bytes without control characters".into());
    }
    if let Some((issuer, subject)) = binding
        && !valid_binding(issuer, subject)
    {
        return Err("invalid workforce issuer or subject".into());
    }
    let principal = sqlx::query("INSERT INTO gwad.principals AS p(employee,label,issuer,subject) VALUES($1,$2,$3,$4)
        ON CONFLICT(employee) DO UPDATE SET label=excluded.label,issuer=excluded.issuer,subject=excluded.subject
        WHERE p.kind='employee' AND (p.issuer IS NULL OR (p.issuer,p.subject)=(excluded.issuer,excluded.subject))")
        .bind(employee).bind(label).bind(binding.map(|b|b.0)).bind(binding.map(|b|b.1))
        .execute(&mut **tx).await;
    match principal {
        Ok(done) if done.rows_affected() == 1 => {}
        Ok(_) => {
            return Err(
                "this ID belongs to a platform account or another workforce identity".into(),
            );
        }
        Err(e)
            if e.as_database_error()
                .is_some_and(|e| e.is_unique_violation()) =>
        {
            return Err("workforce identity already bound to a different employee".into());
        }
        Err(e) => return Err(e.into()),
    }
    sqlx::query("INSERT INTO gwad.operators(employee,writable,all_gateways,expires_at)
        VALUES($1,$2,$3,CASE WHEN $4 THEN 'infinity'::timestamptz ELSE statement_timestamp()+interval '8 hours' END)
        ON CONFLICT(employee) DO UPDATE SET issuance_id=DEFAULT,writable=excluded.writable,
            all_gateways=excluded.all_gateways,expires_at=excluded.expires_at")
        .bind(employee).bind(writable).bind(recipients.is_none()).bind(binding.is_some()).execute(&mut **tx).await?;
    sqlx::query("DELETE FROM gwad.credentials WHERE employee=$1 AND NOT workforce")
        .bind(employee)
        .execute(&mut **tx)
        .await?;
    sqlx::query("DELETE FROM gwad.assignments WHERE employee=$1")
        .bind(employee)
        .execute(&mut **tx)
        .await?;
    if let Some(ids) = recipients {
        sqlx::query("INSERT INTO gwad.assignments(employee,recipient) SELECT $1,unnest($2::bytea[]) ON CONFLICT DO NOTHING")
            .bind(employee).bind(ids).execute(&mut **tx).await?;
    }
    Ok(())
}

impl Store {
    pub async fn workforce_grant(
        &mut self,
        issuer: &str,
        subject: &str,
        employee: &str,
        label: &str,
        writable: bool,
        recipients: Option<Vec<Vec<u8>>>,
    ) -> Result<()> {
        let mut tx = self.db.begin().await?;
        let result = replace_grant(
            &mut tx,
            employee,
            label,
            Some((issuer, subject)),
            writable,
            recipients,
        )
        .await;
        match result {
            Ok(()) => Ok(tx.commit().await?),
            Err(e) => {
                tx.rollback().await?;
                Err(e)
            }
        }
    }

    pub async fn disable_identity(&mut self, issuer: &str, subject: &str) -> Result<()> {
        if !valid_binding(issuer, subject) {
            return Err("invalid workforce issuer or subject".into());
        }
        let mut tx = self.db.begin().await?;
        // Serialize enable/disable on the persistent binding even when the grant is already absent.
        let employee: Option<String> = sqlx::query_scalar(
            "SELECT employee FROM gwad.principals
            WHERE issuer=$1 AND subject=$2 FOR UPDATE",
        )
        .bind(issuer)
        .bind(subject)
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(employee) = employee {
            sqlx::query("DELETE FROM gwad.operators WHERE employee=$1")
                .bind(employee)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn rename_identity(&mut self, employee: &str, label: &str) -> Result<()> {
        if !valid_label(label) {
            return Err("invalid employee display label".into());
        }
        let done = sqlx::query(
            "UPDATE gwad.principals SET label=$2 WHERE employee=$1 AND issuer IS NOT NULL",
        )
        .bind(employee)
        .bind(label)
        .execute(&mut self.db)
        .await?;
        if done.rows_affected() != 1 {
            return Err("unknown workforce employee".into());
        }
        Ok(())
    }

    pub async fn save_login(
        &mut self,
        state: &str,
        binding: &str,
        attempt: &LoginAttempt,
    ) -> Result<bool> {
        let mut tx = self.db.begin().await?;
        // One database-wide lock orders count and admission; callbacks only delete rows.
        sqlx::query("SELECT pg_advisory_xact_lock(1196904772, 2)")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM gwad.login_attempts WHERE expires_at <= statement_timestamp()")
            .execute(&mut *tx)
            .await?;
        let saved=sqlx::query("INSERT INTO gwad.login_attempts(state_digest,binding_digest,nonce,verifier,destination)
            SELECT $1,$2,$3,$4,$5 WHERE (SELECT count(*) FROM gwad.login_attempts)<1024")
            .bind(Sha256::digest(state.as_bytes()).as_slice()).bind(Sha256::digest(binding.as_bytes()).as_slice())
            .bind(&attempt.nonce).bind(&attempt.verifier).bind(&attempt.destination).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(saved.rows_affected() == 1)
    }

    pub async fn take_login(&mut self, state: &str, binding: &str) -> Result<Option<LoginAttempt>> {
        let row:Option<(String,String,String)>=sqlx::query_as("DELETE FROM gwad.login_attempts
            WHERE state_digest=$1 AND binding_digest=$2 AND expires_at>clock_timestamp() RETURNING nonce,verifier,destination")
            .bind(Sha256::digest(state.as_bytes()).as_slice()).bind(Sha256::digest(binding.as_bytes()).as_slice())
            .fetch_optional(&mut self.db).await?;
        Ok(row.map(|(nonce, verifier, destination)| LoginAttempt {
            nonce,
            verifier,
            destination,
        }))
    }

    pub async fn issue_session(
        &mut self,
        issuer: &str,
        subject: &str,
        secret: &str,
    ) -> Result<bool> {
        let mut tx = self.db.begin().await?;
        let employee: Option<String> = sqlx::query_scalar(
            "SELECT o.employee FROM gwad.principals p
            JOIN gwad.operators o USING(employee) WHERE p.issuer=$1 AND p.subject=$2
            AND o.expires_at>clock_timestamp() FOR UPDATE OF o",
        )
        .bind(issuer.to_owned())
        .bind(subject.to_owned())
        .fetch_optional(&mut *tx)
        .await?;
        let Some(employee) = employee else {
            tx.rollback().await?;
            return Ok(false);
        };
        // Keep the eight newest desk sessions per grant. Signing in from a ninth
        // browser ends the oldest session; all devices are removed on disable.
        sqlx::query("DELETE FROM gwad.credentials WHERE digest IN (
            SELECT digest FROM gwad.credentials WHERE employee=$1 ORDER BY issued_at DESC,digest OFFSET 7)")
            .bind(&employee).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO gwad.credentials(digest,employee,workforce) VALUES($1,$2,true)")
            .bind(Sha256::digest(secret.as_bytes()).to_vec())
            .bind(employee)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Remove expired material even when the desk receives no sign-in traffic.
    pub async fn reap_expired() {
        use std::time::Duration;
        loop {
            let result = async { Self::open().await?.prune_expired().await }.await;
            let delay = match result {
                Ok(true) => 1,
                Ok(false) => 60,
                Err(_) => {
                    eprintln!("gwad: expired credential cleanup unavailable");
                    60
                }
            };
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }
    }

    pub(super) async fn prune_expired(&mut self) -> Result<bool> {
        let row:(i64,i64)=sqlx::query_as("WITH attempts AS (
            DELETE FROM gwad.login_attempts WHERE state_digest IN (SELECT state_digest FROM gwad.login_attempts
            WHERE expires_at<=statement_timestamp() ORDER BY expires_at LIMIT 256 FOR UPDATE SKIP LOCKED) RETURNING 1
        ), sessions AS (
            DELETE FROM gwad.credentials WHERE digest IN (SELECT digest FROM gwad.credentials
            WHERE expires_at<=statement_timestamp() ORDER BY expires_at LIMIT 256 FOR UPDATE SKIP LOCKED) RETURNING 1
        ) SELECT (SELECT count(*) FROM attempts), (SELECT count(*) FROM sessions)")
            .fetch_one(&mut self.db).await?;
        Ok(row.0 == 256 || row.1 == 256)
    }

    pub async fn logout(&mut self, secret: &str) -> Result<()> {
        sqlx::query("DELETE FROM gwad.credentials WHERE digest=$1 AND workforce")
            .bind(Sha256::digest(secret.as_bytes()).to_vec())
            .execute(&mut self.db)
            .await?;
        Ok(())
    }
}
