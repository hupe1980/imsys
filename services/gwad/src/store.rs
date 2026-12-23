pub mod access;
pub mod accounts;
mod dispatch;
pub(crate) mod identity;
pub(crate) mod installation;
pub(crate) mod inventory;
pub(crate) mod limit;
pub(crate) mod management;
pub(crate) mod queue;
pub(crate) use dispatch::Candidate;
pub(crate) mod receipts;
mod rollover;

use super::Result;
use management::Outcome;
use smgw_wan::{ProfileWindow, transport::Answer, trigger::Refusal};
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
    pub kind: Kind,
    /// The slots a delivery names; a read has none.
    pub window: Option<ProfileWindow>,
    pub state: State,
    pub predecessor: Option<i64>,
    pub created_by: String,
    pub created_by_id: String,
    pub replaced_by: Option<String>,
    pub replaced_by_id: Option<String>,
    pub client_reference: Option<String>,
    pub metering_point: Option<String>,
    /// The household's installation was erased (033).
    pub erased: bool,
    /// When it was placed, in UTC seconds.
    pub created_at: i64,
    /// What a limit order asks for and what came of it; an erasure deletes it.
    pub limit: Option<limit::Order>,
}

/// What an order asks of the gateway: to deliver to its EMT, to report on
/// itself, or to limit a device's power. None reads the consumer log or a meter value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The three-slot window, exported from the profile's history.
    Historic,
    /// The current reading, delivered now (the window's first slot names the day).
    OnDemand,
    /// Device, clock, security module, firmware update and visible meters.
    State,
    /// New system log entries.
    SystemLog,
    /// New calibration log entries.
    CalibrationLog,
    /// A power limit for the site's controllable devices (§ 14a EnWG, § 9 EEG).
    Limit,
}

impl Kind {
    /// The order makes the gateway deliver to its EMT.
    pub fn delivers(self) -> bool {
        matches!(self, Kind::Historic | Kind::OnDemand)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Historic => "historic",
            Kind::OnDemand => "on_demand",
            Kind::State => "state",
            Kind::SystemLog => "system_log",
            Kind::CalibrationLog => "calibration_log",
            Kind::Limit => "limit",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "historic" => Some(Kind::Historic),
            "on_demand" => Some(Kind::OnDemand),
            "state" => Some(Kind::State),
            "system_log" => Some(Kind::SystemLog),
            "calibration_log" => Some(Kind::CalibrationLog),
            "limit" => Some(Kind::Limit),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum State {
    Pending,
    /// The gateway accepted the order and delivers to its EMT.
    Accepted,
    /// The desk holds what it read.
    Completed,
    /// The gateway or the device refused the order. A limit whose dispatch
    /// stopped without an answer has no refusal.
    Failed(Option<Refusal>),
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

/// A client reference already names an order with other content (conventions REF-4).
#[derive(Debug)]
pub struct Reused;

impl std::fmt::Display for Reused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "this client reference already names an order of another gateway, revision, kind, window or limit",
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

/// What an order asks the gateway for.
#[derive(Clone, Copy)]
struct Content {
    kind: Kind,
    window: Option<ProfileWindow>,
    limit: Option<limit::Request>,
}

async fn matching_submission(
    db: &mut PgConnection,
    actor: &str,
    key: &str,
    gateway_id: i64,
    revision: Option<i64>,
    Content {
        kind,
        window,
        limit,
    }: Content,
) -> Result<Option<i64>> {
    let row = sqlx::query(
        "SELECT j.id,j.gateway_id,j.revision,j.kind,j.first_utc,j.erased_at IS NOT NULL AS erased,
                l.direction,l.max_watts,l.duration_seconds,l.test
         FROM gwad.jobs j LEFT JOIN gwad.limits l ON l.job_id=j.id
         WHERE j.created_by=$1 AND j.request_key=$2",
    )
    .bind(actor)
    .bind(key)
    .fetch_optional(db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let original_revision: i64 = row.try_get("revision")?;
    if row.try_get::<i64, _>("gateway_id")? != gateway_id
        || row.try_get::<Option<i64>, _>("first_utc")? != window.map(|w| w.first())
        || row.try_get::<&str, _>("kind")? != kind.as_str()
        || revision.is_some_and(|r| r != original_revision)
        || match limit {
            // The limit is gone with its household; the order still answers its repeat.
            Some(_) if row.try_get("erased")? => false,
            Some(request) => limit::Request::from_row(&row)? != request,
            None => false,
        }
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
        kind: Kind,
        window: impl Into<Option<ProfileWindow>>,
    ) -> Result<Job> {
        let window = window.into();
        if kind == Kind::Limit || kind.delivers() != window.is_some() {
            return Err("a delivery order names its window; state and log orders have none".into());
        }
        let content = Content {
            kind,
            window,
            limit: None,
        };
        self.place(key, recipient, revision, content).await
    }

    /// Place an order to limit the site's power. The site's record must name a
    /// control path, and a plant that feeds nothing in takes no production limit.
    pub async fn submit_limit(
        &mut self,
        key: &str,
        recipient: [u8; 9],
        revision: Option<i64>,
        request: limit::Request,
    ) -> Result<Job> {
        let content = Content {
            kind: Kind::Limit,
            window: None,
            limit: Some(request),
        };
        self.place(key, recipient, revision, content).await
    }

    async fn place(
        &mut self,
        key: &str,
        recipient: [u8; 9],
        revision: Option<i64>,
        content: Content,
    ) -> Result<Job> {
        let Content {
            kind,
            window,
            limit,
        } = content;
        if !valid_reference(key) {
            return Err(
                "a client reference has 1 to 128 printable ASCII characters and no space at either end"
                    .into(),
            );
        }
        // Events report instants in RFC 3339, which ends with year 9999.
        if window.is_some_and(|w| w.first() > 253_402_298_100) {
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
            access::authorize_write(&mut tx, self.credential.as_deref(), gateway_id, false).await?;
        if let Some(id) =
            matching_submission(&mut tx, &self.actor, key, gateway_id, revision, content).await?
        {
            tx.commit().await?;
            return self.get(id).await;
        }
        // Serialize new jobs with inventory review, including while a previous read awaits its peer.
        // The gateway comes before its installation, as binding one locks them.
        sqlx::query("SELECT id FROM gwad.gateways WHERE id=$1 FOR KEY SHARE")
            .bind(gateway_id)
            .execute(&mut *tx)
            .await?;
        let control_path = match limit {
            Some(request) => Some(limit::check_site(&mut tx, gateway_id, &request).await?),
            None => None,
        };
        let created: Option<i64> = sqlx::query_scalar(
            "INSERT INTO gwad.jobs(request_key,client_reference,metering_point,gateway_id,revision,peer_pin,kind,first_utc,created_by,created_label)
             SELECT $1,$1,(SELECT metering_point FROM gwad.installations i WHERE i.gateway_id=g.id),
                    g.id,r.revision,r.peer_pin,$7,$4,$5,$6 FROM gwad.gateways g
             JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
             WHERE g.id=$2 AND r.active AND r.tr_edition='2.0' AND ($3::bigint IS NULL OR r.revision=$3)
             ON CONFLICT (created_by,request_key) DO NOTHING RETURNING id",
        )
        .bind(key)
        .bind(gateway_id)
        .bind(revision)
        .bind(window.map(|w| w.first()))
        .bind(&self.actor)
        .bind(label)
        .bind(kind.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        if let (Some(id), Some(request), Some(path)) = (created, limit, control_path) {
            limit::insert(&mut tx, id, gateway_id, &request, path).await?;
        }
        let Some(id) =
            matching_submission(&mut tx, &self.actor, key, gateway_id, revision, content).await?
        else {
            inventory::require_wan_api(&mut tx, gateway_id).await?;
            return Err("recipient retired or revision changed; review the current target".into());
        };
        tx.commit().await?;
        self.get(id).await
    }

    pub async fn get(&mut self, id: i64) -> Result<Job> {
        let row = sqlx::query(
            "SELECT j.created_by,j.created_label,j.replaced_by,j.replaced_label,j.gateway_id,j.revision, g.recipient, j.peer_pin, j.kind, j.first_utc, j.state, j.refusal, j.successor_id,
                    j.rollover_reason, child.peer_pin AS replacement_pin, parent.id AS predecessor,
                    j.client_reference, j.metering_point, j.erased_at IS NOT NULL AS erased,
                    extract(epoch FROM j.created_at)::bigint AS created_at
             FROM gwad.jobs j JOIN gwad.gateways g ON g.id = j.gateway_id
             LEFT JOIN gwad.jobs child ON child.id = j.successor_id
             LEFT JOIN gwad.jobs parent ON parent.successor_id = j.id
             WHERE j.id = $1 AND ($2::bytea IS NULL OR EXISTS(SELECT FROM gwad.visible_recipients a WHERE a.digest=$2 AND a.recipient=g.recipient))",
        )
        .bind(id)
        .bind(self.credential.as_deref())
        .fetch_optional(&mut self.db)
        .await?
        .ok_or("unknown order ID")?;
        let window = row
            .try_get::<Option<i64>, _>("first_utc")?
            .map(ProfileWindow::new)
            .transpose()?;
        let state = match row.try_get::<&str, _>("state")? {
            "pending" => State::Pending,
            "accepted" => State::Accepted,
            "completed" => State::Completed,
            "failed" => State::Failed(
                row.try_get::<Option<&str>, _>("refusal")?
                    .map(str::parse)
                    .transpose()?,
            ),
            "superseded" => State::Superseded {
                successor: row.try_get("successor_id")?,
                reason: row.try_get("rollover_reason")?,
                replacement_pin: row.try_get::<&[u8], _>("replacement_pin")?.try_into()?,
            },
            _ => return Err("invalid persisted job state".into()),
        };
        let kind = Kind::parse(row.try_get("kind")?).ok_or("invalid persisted order kind")?;
        let limit = match kind {
            Kind::Limit => limit::get(&mut self.db, id).await?,
            _ => None,
        };
        Ok(Job {
            id,
            gateway_id: row.try_get("gateway_id")?,
            revision: row.try_get("revision")?,
            kind,
            limit,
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
            created_at: row.try_get("created_at")?,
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
        let label = access::authorize_write(
            &mut tx,
            self.store.credential.as_deref(),
            self.gateway_id,
            true,
        )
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

    /// Commit what the gateway answered: the order's end, what it read, and
    /// their events, together or not at all.
    pub async fn finish(&mut self, outcome: impl Into<Outcome>) -> Result<()> {
        let outcome = outcome.into();
        let attempt = self.attempt.ok_or("no dispatch reserved by this worker")?;
        let (state, refusal) = match &outcome {
            Outcome::Delivery(Answer::Accepted) => ("accepted", None),
            Outcome::Delivery(Answer::Refused(refusal)) | Outcome::Refused(refusal) => {
                ("failed", Some(refusal.to_string()))
            }
            Outcome::Read(_) => ("completed", None),
            Outcome::Limit { evidence, .. } => match limit::refusal(evidence) {
                None => ("completed", None),
                refused => ("failed", refused),
            },
        };
        let mut tx = self.store.db.begin().await?;
        // A household erased while its order was in flight gets no event, and
        // nothing read from its gateway is kept.
        let erased: Option<bool> = sqlx::query_scalar(
            "UPDATE gwad.jobs j SET state=$2, refusal=$4, settled_at=clock_timestamp() FROM gwad.gateways g
            WHERE j.id=$1 AND j.state='pending' AND g.id=j.gateway_id AND g.last_second=$3
            RETURNING j.erased_at IS NOT NULL",
        )
        .bind(self.id)
        .bind(state)
        .bind(attempt)
        .bind(&refusal)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(erased) = erased else {
            return Err("dispatch reservation is stale or the order is terminal".into());
        };
        sqlx::query("UPDATE gwad.gateways SET last_contact=clock_timestamp() WHERE id=$1")
            .bind(self.gateway_id)
            .execute(&mut *tx)
            .await?;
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
        if !erased {
            match &outcome {
                Outcome::Delivery(answer) => {
                    crate::events::store::order_outcome(&mut tx, self.id, answer, None).await?;
                }
                Outcome::Read(reading) => {
                    management::record(&mut tx, self.id, self.gateway_id, reading).await?;
                }
                Outcome::Limit { entries, evidence } => {
                    limit::answered(&mut tx, self.id, self.gateway_id, entries, evidence).await?;
                }
                Outcome::Refused(_) => limit::failed(&mut tx, self.id).await?,
            }
        }
        tx.commit().await?;
        self.attempt = None;
        Ok(())
    }
}

/// A fresh database on the test server. Tests that dispatch take advisory
/// locks on gateway ids, which are per database; sharing one would let a test
/// see another's gateway as busy.
#[cfg(test)]
pub(crate) async fn isolated_database(url: &str) -> Result<String> {
    let mut admin = PgConnection::connect_with(&options(url)?).await?;
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis();
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("gwad_test_{}_{next}_{nonce}", std::process::id());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("CREATE DATABASE {name}")))
        .execute(&mut admin)
        .await?;
    let (base, query) = url
        .split_once('?')
        .map_or((url, None), |(b, q)| (b, Some(q)));
    let server = base
        .rsplit_once('/')
        .filter(|(server, _)| !server.ends_with('/'))
        .ok_or("expected a database name in the test URL")?
        .0;
    Ok(match query {
        Some(query) => format!("{server}/{name}?{query}"),
        None => format!("{server}/{name}"),
    })
}

#[cfg(test)]
pub(crate) mod tests;
