pub mod access;
mod dispatch;
pub(crate) mod identity;
pub(crate) mod installation;
pub(crate) mod inventory;
mod queue;
pub(crate) use dispatch::Candidate;
pub(crate) mod receipts;
mod rollover;

use super::Result;
use gwa_core::{ProfileWindow, Record};
use sqlx::{
    Connection, PgConnection, Row,
    postgres::{PgConnectOptions, PgSslMode},
};
use std::{env, net::IpAddr, time::Duration};

#[derive(Debug, PartialEq, Eq)]
pub struct Job {
    pub id: i64,
    gateway_id: i64,
    pub recipient: [u8; 9],
    pub pin: [u8; 32],
    pub revision: i64,
    pub window: ProfileWindow,
    pub state: State,
    pub predecessor: Option<i64>,
    pub created_by: String,
    pub created_by_id: String,
    pub replaced_by: Option<String>,
    pub replaced_by_id: Option<String>,
    pub client_reference: Option<String>,
    pub metering_point: Option<String>,
    /// The readings were erased with the household's installation (033).
    pub erased: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    Succeeded(Vec<Record>),
    MeterUnavailable,
    Superseded {
        successor: i64,
        replacement_pin: [u8; 32],
        reason: String,
    },
}

pub struct Store {
    db: PgConnection,
    actor: String,
    credential: Option<Vec<u8>>,
}

fn options(url: &str) -> Result<PgConnectOptions> {
    if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
        return Err("expected a postgres:// or postgresql:// connection URL".into());
    }
    let mut options: PgConnectOptions = url
        .parse()
        .map_err(|_| "invalid PostgreSQL connection URL")?;
    let host = options.get_host();
    if options.get_socket().is_none()
        && !host.starts_with('/')
        && host != "localhost"
        && !host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    {
        options = options.ssl_mode(PgSslMode::VerifyFull);
    }
    Ok(options.options([
        ("search_path", "pg_catalog"),
        ("statement_timeout", "5s"),
        ("lock_timeout", "3s"),
        ("synchronous_commit", "on"),
    ]))
}

/// A client reference already names a read with other content (conventions REF-4).
#[derive(Debug)]
pub struct Reused;

impl std::fmt::Display for Reused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "this client reference already names a read of another gateway, revision or window",
        )
    }
}

impl std::error::Error for Reused {}

/// 1 to 128 printable ASCII characters without a space at either end (REF-1).
pub fn valid_reference(reference: &str) -> bool {
    let bytes = reference.as_bytes();
    (1..=128).contains(&bytes.len())
        && bytes.iter().all(|b| (b' '..=b'~').contains(b))
        && bytes[0] != b' '
        && bytes[bytes.len() - 1] != b' '
}

async fn matching_submission(
    db: &mut PgConnection,
    actor: &str,
    key: &str,
    gateway_id: i64,
    revision: Option<i64>,
    window: ProfileWindow,
) -> Result<Option<i64>> {
    let row = sqlx::query(
        "SELECT id,gateway_id,revision,first_utc FROM gwad.jobs WHERE created_by=$1 AND request_key=$2",
    )
    .bind(actor).bind(key).fetch_optional(db).await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let original_revision: i64 = row.try_get("revision")?;
    if row.try_get::<i64, _>("gateway_id")? != gateway_id
        || row.try_get::<i64, _>("first_utc")? != window.first()
        || revision.is_some_and(|r| r != original_revision)
    {
        return Err(Reused.into());
    }
    Ok(Some(row.try_get("id")?))
}

impl Store {
    fn database_url() -> Result<String> {
        Ok(env::var("GWAD_DATABASE_URL")
            .map_err(|_| "set GWAD_DATABASE_URL to a PostgreSQL connection URL")?)
    }
    pub async fn open() -> Result<Self> {
        Self::connect(&Self::database_url()?).await
    }
    pub fn authentication_pool() -> Result<sqlx::PgPool> {
        Ok(sqlx::postgres::PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(5))
            .connect_lazy_with(options(&Self::database_url()?)?))
    }
    pub(crate) async fn connect(url: &str) -> Result<Self> {
        let db = tokio::time::timeout(
            Duration::from_secs(5),
            PgConnection::connect_with(&options(url)?),
        )
        .await??;
        Ok(Self {
            db,
            actor: "local-cli".into(),
            credential: None,
        })
    }

    pub(crate) fn connection(&mut self) -> &mut PgConnection {
        &mut self.db
    }

    pub async fn init(&mut self) -> Result<()> {
        let mut tx = self.db.begin().await?;
        // Two-integer advisory keys occupy a separate namespace from dispatch locks.
        sqlx::query("SELECT pg_advisory_xact_lock(1196904772, 0)")
            .execute(&mut *tx)
            .await?;
        if let Err(error) = sqlx::raw_sql(include_str!("store/schema.sql"))
            .execute(&mut *tx)
            .await
        {
            tx.rollback().await?;
            if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("42703") {
                return Err("incompatible gwad schema; initialize a fresh database".into());
            }
            return Err(error.into());
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn submit(
        &mut self,
        key: &str,
        recipient: [u8; 9],
        revision: Option<i64>,
        window: ProfileWindow,
    ) -> Result<Job> {
        if !valid_reference(key) {
            return Err(
                "a client reference has 1 to 128 printable ASCII characters and no space at either end"
                    .into(),
            );
        }
        // Events report instants in RFC 3339, which ends with year 9999.
        if window.first() > 253_402_298_100 {
            return Err("the window must end by 9999-12-31T23:59:59Z".into());
        }
        let mut tx = self.db.begin().await?;
        let gateway_id: i64 = sqlx::query_scalar(
            "SELECT id FROM gwad.gateways g WHERE recipient=$1
             AND ($2::bytea IS NULL OR EXISTS (SELECT FROM gwad.visible_recipients a
                 WHERE a.digest=$2 AND a.recipient=g.recipient))",
        )
        .bind(recipient.as_slice())
        .bind(self.credential.as_deref())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or("unknown gateway recipient")?;
        let label =
            access::authorize_write(&mut tx, self.credential.as_deref(), gateway_id).await?;
        if let Some(id) =
            matching_submission(&mut tx, &self.actor, key, gateway_id, revision, window).await?
        {
            tx.commit().await?;
            return self.get(id).await;
        }
        // Serialize new jobs with inventory review, including while a previous read awaits its peer.
        sqlx::query("SELECT id FROM gwad.gateways WHERE id=$1 FOR KEY SHARE")
            .bind(gateway_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO gwad.jobs(request_key,client_reference,metering_point,gateway_id,revision,peer_pin,first_utc,created_by,created_label)
             SELECT $1,$1,(SELECT metering_point FROM gwad.installations i WHERE i.gateway_id=g.id),
                    g.id,r.revision,r.peer_pin,$4,$5,$6 FROM gwad.gateways g
             JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
             WHERE g.id=$2 AND r.active AND ($3::bigint IS NULL OR r.revision=$3)
             ON CONFLICT (created_by,request_key) DO NOTHING",
        )
        .bind(key)
        .bind(gateway_id)
        .bind(revision)
        .bind(window.first())
        .bind(&self.actor)
        .bind(label)
        .execute(&mut *tx)
        .await?;
        let id = matching_submission(&mut tx, &self.actor, key, gateway_id, revision, window)
            .await?
            .ok_or("recipient retired or revision changed; review the current target")?;
        tx.commit().await?;
        self.get(id).await
    }

    pub async fn get(&mut self, id: i64) -> Result<Job> {
        let row = sqlx::query(
            "SELECT j.created_by,j.created_label,j.replaced_by,j.replaced_label,j.gateway_id,j.revision, g.recipient, j.peer_pin, j.first_utc, j.state, j.successor_id,
                    j.rollover_reason, child.peer_pin AS replacement_pin, parent.id AS predecessor,
                    j.client_reference, j.metering_point, j.erased_at IS NOT NULL AS erased
             FROM gwad.jobs j JOIN gwad.gateways g ON g.id = j.gateway_id
             LEFT JOIN gwad.jobs child ON child.id = j.successor_id
             LEFT JOIN gwad.jobs parent ON parent.successor_id = j.id
             WHERE j.id = $1 AND ($2::bytea IS NULL OR EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.digest=$2 AND a.recipient=g.recipient))",
        )
        .bind(id)
        .bind(self.credential.as_deref())
        .fetch_optional(&mut self.db)
        .await?
        .ok_or("unknown GWA job ID")?;
        let window = ProfileWindow::new(row.try_get("first_utc")?)?;
        let state = match row.try_get::<&str, _>("state")? {
            "pending" => State::Pending,
            "meter_unavailable" => State::MeterUnavailable,
            "superseded" => State::Superseded {
                successor: row.try_get("successor_id")?,
                reason: row.try_get("rollover_reason")?,
                replacement_pin: row.try_get::<&[u8], _>("replacement_pin")?.try_into()?,
            },
            "succeeded" => {
                let mut records = Vec::new();
                for r in sqlx::query(
                    "SELECT reference_utc, measured_utc, coefficient::text, scale, meter_status
                    FROM gwad.records WHERE job_id=$1 ORDER BY reference_utc LIMIT 4",
                )
                .bind(id)
                .fetch_all(&mut self.db)
                .await?
                {
                    records.push(Record {
                        reference_utc: r.try_get("reference_utc")?,
                        measured_utc: r.try_get("measured_utc")?,
                        coefficient: r.try_get::<&str, _>("coefficient")?.parse()?,
                        scale: r.try_get::<i16, _>("scale")?.try_into()?,
                        meter_status: r
                            .try_get::<Option<i64>, _>("meter_status")?
                            .map(u32::try_from)
                            .transpose()?,
                    });
                }
                window.validate(&records)?;
                State::Succeeded(records)
            }
            _ => return Err("invalid persisted job state".into()),
        };
        Ok(Job {
            id,
            gateway_id: row.try_get("gateway_id")?,
            revision: row.try_get("revision")?,
            recipient: row.try_get::<&[u8], _>("recipient")?.try_into()?,
            pin: row.try_get::<&[u8], _>("peer_pin")?.try_into()?,
            window,
            created_by: row.try_get("created_label")?,
            created_by_id: row.try_get("created_by")?,
            replaced_by: row.try_get("replaced_label")?,
            replaced_by_id: row.try_get("replaced_by")?,
            predecessor: row.try_get("predecessor")?,
            client_reference: row.try_get("client_reference")?,
            metering_point: row.try_get("metering_point")?,
            erased: row.try_get("erased")?,
            state,
        })
    }

    pub async fn try_worker(mut self, job: &Job) -> Result<Worker> {
        let locked: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1)")
            .bind(job.gateway_id)
            .fetch_one(&mut self.db)
            .await?;
        if !locked {
            return Err("another GWA worker is active for this recipient".into());
        }
        Ok(Worker {
            store: self,
            id: job.id,
            gateway_id: job.gateway_id,
            window: job.window,
            attempt: None,
            receipt: None,
        })
    }
}

/// Owns the physical session. Dropping it releases this recipient's lock.
pub struct Worker {
    store: Store,
    id: i64,
    gateway_id: i64,
    window: ProfileWindow,
    attempt: Option<i64>,
    receipt: Option<i32>,
}

impl Worker {
    pub async fn get(&mut self) -> Result<Job> {
        self.store.get(self.id).await
    }

    pub async fn target(&mut self, job: &Job) -> Result<inventory::Route> {
        let revision = self
            .store
            .current_route(job.recipient)
            .await?
            .filter(|r| r.active && r.revision == job.revision)
            .ok_or("gateway retired or revision changed; review the current target")?;
        Ok(revision.route)
    }

    pub async fn reserve(&mut self, now: i64) -> Result<Option<i64>> {
        if self.attempt.is_some() {
            return Err("this worker already reserved a dispatch".into());
        }
        let mut tx = self.store.db.begin().await?;
        let label =
            access::authorize_write(&mut tx, self.store.credential.as_deref(), self.gateway_id)
                .await?;
        // Admission locks this same job, so its commit is ordered against a one-shot reservation.
        sqlx::query("SELECT FROM gwad.jobs WHERE id=$1 FOR UPDATE")
            .bind(self.id)
            .execute(&mut *tx)
            .await?;
        if dispatch::open_receipt(&mut tx, self.id).await? {
            return Err("an operator dispatch receipt is active for this job".into());
        }
        let changed = sqlx::query(
            "WITH reserved AS (UPDATE gwad.gateways SET last_second=$2 WHERE id=$1
            AND (last_second IS NULL OR last_second < $2) AND EXISTS
            (SELECT 1 FROM gwad.jobs WHERE id=$3 AND gateway_id=$1 AND state='pending' AND revision=gwad.gateways.current_revision) RETURNING id)
             INSERT INTO gwad.dispatch_attempts(job_id,wakeup_utc,employee,employee_label) SELECT $3,$2,$4,$5 FROM reserved",
        )
        .bind(self.gateway_id)
        .bind(now)
        .bind(self.id)
        .bind(&self.store.actor)
        .bind(label)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if changed == 0 {
            let last: Option<i64> = sqlx::query_scalar(
                "SELECT last_second FROM gwad.gateways g
                 JOIN gwad.jobs j ON j.gateway_id = g.id
                 WHERE j.id = $1 AND j.state = 'pending' AND j.revision=g.current_revision",
            )
            .bind(self.id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or("only a pending job can be dispatched")?;
            if last == Some(now) {
                return Ok(None);
            }
            return Err(
                "UTC clock is behind the previous wake-up; retry when the clock recovers".into(),
            );
        }
        tx.commit().await?;
        self.attempt = Some(now);
        Ok(Some(now))
    }

    pub async fn finish(&mut self, outcome: gwa_core::ReadOutcome) -> Result<()> {
        let attempt = self.attempt.ok_or("no dispatch reserved by this worker")?;
        let (state, rows) = match outcome {
            gwa_core::ReadOutcome::Profile(rows) => {
                self.window.validate(&rows)?;
                ("succeeded", rows)
            }
            gwa_core::ReadOutcome::MeterUnavailable => ("meter_unavailable", Vec::new()),
        };
        let mut tx = self.store.db.begin().await?;
        // A household erased while its read was in flight keeps no readings and gets no event.
        let erased: Option<bool> = sqlx::query_scalar(
            "UPDATE gwad.jobs j SET state=$2 FROM gwad.gateways g
            WHERE j.id=$1 AND j.state='pending' AND g.id=j.gateway_id AND g.last_second=$3
            RETURNING j.erased_at IS NOT NULL",
        )
        .bind(self.id)
        .bind(state)
        .bind(attempt)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(erased) = erased else {
            return Err("dispatch reservation is stale or job is terminal".into());
        };
        let rows = if erased { Vec::new() } else { rows };
        if let Some(number) = self.receipt {
            let updated = sqlx::query(
                "UPDATE gwad.dispatch_receipts
                SET state='completed', reason=NULL, next_eligible_at=NULL
                WHERE job_id=$1 AND number=$2 AND state='running' AND last_wakeup=$3",
            )
            .bind(self.id)
            .bind(number)
            .bind(attempt)
            .execute(&mut *tx)
            .await?;
            if updated.rows_affected() != 1 {
                return Err("dispatch reservation no longer owns the receipt".into());
            }
        } else {
            dispatch::close_external(&mut tx, self.id, "external_completion").await?;
        }
        for r in &rows {
            sqlx::query(
                "INSERT INTO gwad.records
                 (job_id, reference_utc, measured_utc, coefficient, scale, meter_status)
                 VALUES ($1, $2, $3, $4::text::numeric, $5, $6)",
            )
            .bind(self.id)
            .bind(r.reference_utc)
            .bind(r.measured_utc)
            .bind(r.coefficient.to_string())
            .bind(i16::from(r.scale))
            .bind(r.meter_status.map(i64::from))
            .execute(&mut *tx)
            .await?;
        }
        if !erased {
            let outcome = match state {
                "succeeded" => crate::events::store::Outcome::Completed(&rows),
                _ => crate::events::store::Outcome::Failed,
            };
            crate::events::store::read_outcome(&mut tx, self.id, outcome).await?;
        }
        tx.commit().await?;
        self.attempt = None;
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests;
