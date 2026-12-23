//! Power limits (043): placing one for a site, the evidence from the gateway's
//! log, and when it ends.
//!
//! The gateway logs that it sent a limit and what the device answered, but not
//! that a limit ran out. So the dispatcher ends each limit on its own clock, and
//! the event says that this end was computed.
use super::{
    Result, Store, management,
    management::{Entry, Mark},
};
use crate::events::{
    Actor, CONTROL_PATH_TESTED, Fact, LIMIT_CONFIRMED, LIMIT_ENDED, LIMIT_FAILED, instant,
    recipient_hex, store as outbox,
};
use serde_json::{Value, json};
use smgw_wan::control::{ANSWERED, Cap, Direction, Limit, SENT, VENDOR};
use sqlx::{Connection, PgConnection, Row, postgres::PgRow};

/// How a limit reaches the site's devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlPath {
    /// Through a control box (FNN Steuerbox).
    Box,
    /// By the gateway itself.
    Direct,
}

impl ControlPath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Box => "box",
            Self::Direct => "direct",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "box" => Some(Self::Box),
            "direct" => Some(Self::Direct),
            _ => None,
        }
    }
}

/// What a limit order asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub limit: Limit,
    /// The order tests the control path, and its result is reported with a date.
    pub test: bool,
}

impl Request {
    pub(super) fn from_row(row: &PgRow) -> Result<Self> {
        let whole = |name| -> Result<Option<u32>> {
            Ok(row
                .try_get::<Option<i64>, _>(name)?
                .map(u32::try_from)
                .transpose()?)
        };
        Ok(Self {
            limit: Limit::new(
                row.try_get::<&str, _>("direction")?.parse()?,
                whole("max_watts")?,
                whole("duration_seconds")?,
            )?,
            test: row.try_get("test")?,
        })
    }
}

/// A limit order as the desk shows it.
#[derive(Debug, PartialEq, Eq)]
pub struct Order {
    pub request: Request,
    pub control_path: ControlPath,
    pub sent: Option<Mark>,
    pub answered: Option<Mark>,
    pub ends_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub end_reason: Option<String>,
}

impl Order {
    fn from_row(row: &PgRow) -> Result<Self> {
        let mark = |record, at| -> Result<Option<Mark>> {
            Ok(row
                .try_get::<Option<i64>, _>(record)?
                .zip(row.try_get(at)?)
                .map(|(record, at)| Mark { record, at }))
        };
        Ok(Self {
            request: Request::from_row(row)?,
            control_path: ControlPath::parse(row.try_get("control_path")?)
                .ok_or("invalid persisted control path")?,
            sent: mark("sent_sequence", "sent_at")?,
            answered: mark("answered_sequence", "answered_at")?,
            ends_at: row.try_get("ends_at")?,
            ended_at: row.try_get("ended_at")?,
            end_reason: row.try_get("end_reason")?,
        })
    }
}

/// Why a limit was not confirmed. The order keeps only the refusal, which tells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    GatewayRefused,
    DeviceRefused,
    Unanswered,
    Undelivered,
}

impl Failure {
    pub fn of(refusal: Option<&str>) -> Self {
        match refusal {
            None => Self::Undelivered,
            Some(code) if code == format!("{VENDOR}.{ANSWERED}.1") => Self::DeviceRefused,
            Some(code) if code == format!("{VENDOR}.{SENT}.0") => Self::Unanswered,
            Some(_) => Self::GatewayRefused,
        }
    }

    /// The name in events.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GatewayRefused => "gateway-refused",
            Self::DeviceRefused => "device-refused",
            Self::Unanswered => "unanswered",
            Self::Undelivered => "undelivered",
        }
    }
}

/// The refusal an order keeps, or `None` when every device confirmed.
pub(super) fn refusal(evidence: &management::Evidence) -> Option<String> {
    match evidence.answered {
        Some((true, _)) => None,
        Some((false, _)) => Some(format!("{VENDOR}.{ANSWERED}.1")),
        None => Some(format!("{VENDOR}.{SENT}.0")),
    }
}

/// Check the site's record in the transaction that places the order.
pub(super) async fn check_site(
    db: &mut PgConnection,
    gateway: i64,
    request: &Request,
) -> Result<ControlPath> {
    let site = sqlx::query(
        "SELECT control_path,zero_feed_in_since IS NOT NULL AS zero_feed_in
         FROM gwad.installations WHERE gateway_id=$1 FOR SHARE",
    )
    .bind(gateway)
    .fetch_optional(db)
    .await?;
    let path = match &site {
        Some(row) => row.try_get::<Option<&str>, _>("control_path")?,
        None => None,
    }
    .and_then(ControlPath::parse)
    .ok_or("this site has no control path; record it with gwad installation set")?;
    if request.limit.direction == Direction::Production
        && site.is_some_and(|row| row.try_get("zero_feed_in").unwrap_or(true))
    {
        return Err("this plant feeds nothing in, so its production takes no limit".into());
    }
    Ok(path)
}

pub(super) async fn insert(
    db: &mut PgConnection,
    order: i64,
    gateway: i64,
    request: &Request,
    path: ControlPath,
) -> Result<()> {
    let cap = request.limit.cap;
    sqlx::query(
        "INSERT INTO gwad.limits(job_id,gateway_id,direction,max_watts,duration_seconds,test,control_path)
         VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(order)
    .bind(gateway)
    .bind(request.limit.direction.as_str())
    .bind(cap.map(|c| i64::from(c.watts)))
    .bind(cap.map(|c| i64::from(c.seconds)))
    .bind(request.test)
    .bind(path.as_str())
    .execute(db)
    .await?;
    Ok(())
}

/// Whether a claimed limit order may be sent now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Turn {
    Now,
    /// Another limit in this direction still awaits its answer, which could be
    /// mistaken for this order's.
    Wait,
    /// One dispatched later was already sent, or the household was erased.
    Over,
}

/// Decide it for receipt `number`, with the order's row locked. Other kinds go now.
pub(super) async fn turn(db: &mut PgConnection, order: i64, number: i32) -> Result<Turn> {
    let (is_limit, over, waits): (bool, bool, bool) = sqlx::query_as(
        "SELECT j.kind='limit',
            l.job_id IS NULL OR EXISTS(SELECT FROM gwad.limits o JOIN gwad.dispatch_attempts a ON a.job_id=o.job_id
                LEFT JOIN gwad.dispatch_receipts r ON (r.job_id,r.number)=(a.job_id,a.receipt_number)
                WHERE (o.gateway_id,o.direction)=(l.gateway_id,l.direction) AND o.job_id<>l.job_id
                AND COALESCE(r.accepted_at,a.reserved_at)>d.accepted_at),
            l.evidence_from IS NULL AND EXISTS(SELECT FROM gwad.limits o JOIN gwad.dispatch_receipts r ON r.job_id=o.job_id
                WHERE (o.gateway_id,o.direction)=(l.gateway_id,l.direction) AND o.job_id<>l.job_id
                AND o.evidence_from IS NOT NULL AND r.state IN ('queued','running','retry_wait'))
         FROM gwad.jobs j JOIN gwad.dispatch_receipts d ON d.job_id=j.id LEFT JOIN gwad.limits l ON l.job_id=j.id
         WHERE j.id=$1 AND d.number=$2",
    )
    .bind(order)
    .bind(number)
    .fetch_one(db)
    .await?;
    Ok(match (is_limit, over, waits) {
        (false, ..) | (true, false, false) => Turn::Now,
        (true, true, _) => Turn::Over,
        (true, false, true) => Turn::Wait,
    })
}

/// A successor asks for what its predecessor asked for.
pub(super) async fn inherit(db: &mut PgConnection, order: i64, successor: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO gwad.limits(job_id,gateway_id,direction,max_watts,duration_seconds,test,control_path)
         SELECT $2,gateway_id,direction,max_watts,duration_seconds,test,control_path
         FROM gwad.limits WHERE job_id=$1",
    )
    .bind(order)
    .bind(successor)
    .execute(db)
    .await?;
    Ok(())
}

pub(super) async fn get(db: &mut PgConnection, order: i64) -> Result<Option<Order>> {
    sqlx::query("SELECT * FROM gwad.limits WHERE job_id=$1")
        .bind(order)
        .fetch_optional(db)
        .await?
        .as_ref()
        .map(Order::from_row)
        .transpose()
}

/// What a limit event says about its order.
pub(crate) struct Facts {
    pub order: i64,
    pub gateway: String,
    pub client_reference: Option<String>,
    pub metering_point: String,
    pub refusal: Option<String>,
    pub limit: Order,
}

async fn facts(db: &mut PgConnection, order: i64) -> Result<Option<(i64, Facts)>> {
    let row = sqlx::query(
        "SELECT l.*,g.recipient,j.client_reference,j.metering_point,j.refusal
         FROM gwad.limits l JOIN gwad.jobs j ON j.id=l.job_id JOIN gwad.gateways g ON g.id=l.gateway_id
         WHERE l.job_id=$1 AND j.metering_point IS NOT NULL",
    )
    .bind(order)
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        let facts = Facts {
            order,
            gateway: recipient_hex(row.try_get::<&[u8], _>("recipient")?),
            client_reference: row.try_get("client_reference")?,
            metering_point: row.try_get("metering_point")?,
            refusal: row.try_get("refusal")?,
            limit: Order::from_row(&row)?,
        };
        Ok((row.try_get("gateway_id")?, facts))
    })
    .transpose()
}

impl Facts {
    fn data(&self) -> Value {
        let mut data = json!({
            "order": self.order,
            "gateway": self.gateway,
            "control_path": self.limit.control_path.as_str(),
            "direction": self.limit.request.limit.direction.as_str(),
            "metering_point": self.metering_point,
        });
        if let Some(reference) = &self.client_reference {
            data["client_reference"] = json!(reference);
        }
        data
    }

    fn limit_data(&self) -> Value {
        let mut data = self.data();
        data["test"] = json!(self.limit.request.test);
        if let Some(Cap { watts, seconds }) = self.limit.request.limit.cap {
            data["max_power_watts"] = json!(watts);
            data["duration_seconds"] = json!(seconds);
        }
        data
    }

    fn add_evidence(&self, data: &mut Value) {
        if let Some(sent) = self.limit.sent {
            data["evidence"] = json!({"sent_sequence": sent.record});
            if let Some(answered) = self.limit.answered {
                data["evidence"]["answered_sequence"] = json!(answered.record);
            }
        }
    }

    fn fact(&self, kind: crate::events::Type, actor: Actor, data: Value) -> Fact {
        let mut fact = Fact::new(kind, self.metering_point.clone(), actor, data);
        fact.subject.clone_from(&self.client_reference);
        fact
    }

    pub(crate) fn confirmed(&self, actor: Actor) -> Result<Fact> {
        let (sent, answered) = self
            .limit
            .sent
            .zip(self.limit.answered)
            .ok_or("a confirmed limit has its evidence")?;
        let mut data = self.limit_data();
        data["sent_at"] = json!(instant(sent.at)?);
        data["confirmed_at"] = json!(instant(answered.at)?);
        if let Some(at) = self.limit.ends_at {
            data["ends_at"] = json!(instant(at)?);
        }
        self.add_evidence(&mut data);
        Ok(self.fact(LIMIT_CONFIRMED, actor, data))
    }

    /// `at` is when the desk learned it.
    pub(crate) fn failed(&self, at: i64, actor: Actor) -> Result<Fact> {
        let failure = Failure::of(self.refusal.as_deref());
        let mut data = self.limit_data();
        data["reason"] = json!(failure.as_str());
        data["failed_at"] = json!(instant(at)?);
        if failure == Failure::GatewayRefused {
            data["refusal"] = json!(self.refusal);
        }
        if let Some(sent) = self.limit.sent {
            data["sent_at"] = json!(instant(sent.at)?);
        }
        self.add_evidence(&mut data);
        Ok(self.fact(LIMIT_FAILED, actor, data))
    }

    pub(crate) fn ended(&self, reason: &str, at: i64, actor: Actor) -> Result<Fact> {
        let mut data = self.limit_data();
        data["reason"] = json!(reason);
        data["basis"] = json!(if reason == "expired" {
            "scheduled"
        } else {
            "observed"
        });
        data["ended_at"] = json!(instant(at)?);
        Ok(self.fact(LIMIT_ENDED, actor, data))
    }

    /// The outcome of a test, at `at` on the German calendar day `day`.
    pub(crate) fn tested(&self, passed: bool, at: i64, day: &str, actor: Actor) -> Result<Fact> {
        let mut data = self.data();
        data["result"] = json!(if passed { "passed" } else { "failed" });
        if !passed {
            data["reason"] = json!(Failure::of(self.refusal.as_deref()).as_str());
        }
        data["tested_at"] = json!(instant(at)?);
        data["tested_on"] = json!(day);
        self.add_evidence(&mut data);
        Ok(self.fact(CONTROL_PATH_TESTED, actor, data))
    }
}

/// Store the evidence of an answered exchange and report it. The order's state
/// is already set. Takes the log entries too, so evidence and log agree.
pub(super) async fn answered(
    db: &mut PgConnection,
    order: i64,
    gateway: i64,
    entries: &[Entry],
    evidence: &management::Evidence,
) -> Result<()> {
    let alarms =
        management::store_log(db, gateway, "system", entries, &management::watched()?).await?;
    let confirmed = match evidence.answered {
        Some((true, mark)) => Some(mark.at),
        _ => None,
    };
    let answer = evidence.answered.map(|(_, mark)| mark);
    let row = sqlx::query(
        "UPDATE gwad.limits SET sent_sequence=$2,sent_at=$3,answered_sequence=$4,answered_at=$5
         WHERE job_id=$1 RETURNING direction,max_watts IS NULL AS lifts",
    )
    .bind(order)
    .bind(evidence.sent.record)
    .bind(evidence.sent.at)
    .bind(answer.map(|m| m.record))
    .bind(answer.map(|m| m.at))
    .fetch_one(&mut *db)
    .await?;
    let mut ended = None;
    if let Some(at) = confirmed {
        let lifts: bool = row.try_get("lifts")?;
        // The earlier limit may have run out before the dispatcher noticed.
        ended = sqlx::query_as::<_, (i64, String, i64)>(
            "UPDATE gwad.limits SET ended_at=LEAST(ends_at,GREATEST(answered_at,$3)),
                 end_reason=CASE WHEN ends_at<=$3 THEN 'expired' ELSE $4 END
             WHERE gateway_id=$1 AND direction=$2 AND ends_at IS NOT NULL AND ended_at IS NULL
             RETURNING job_id,end_reason,ended_at",
        )
        .bind(gateway)
        .bind(row.try_get::<&str, _>("direction")?)
        .bind(at)
        .bind(if lifts { "lifted" } else { "replaced" })
        .fetch_optional(&mut *db)
        .await?;
        sqlx::query("UPDATE gwad.limits SET ends_at=$2+duration_seconds WHERE job_id=$1")
            .bind(order)
            .bind(at)
            .execute(&mut *db)
            .await?;
    }
    // Events last: writing one takes the outbox lock every writer needs.
    let actor = outbox::dispatcher(db, order).await?;
    for alarm in alarms {
        outbox::alarm_raised(db, alarm, &actor).await?;
    }
    if let Some((earlier, reason, at)) = ended {
        let actor = if reason == "expired" {
            Actor::system()
        } else {
            actor.clone()
        };
        report_end(db, earlier, &reason, at, actor).await?;
    }
    report(db, order, confirmed.is_some(), answer.map(|m| m.at), actor).await
}

/// Report a limit order that failed without evidence. Other kinds have none.
pub(super) async fn failed(db: &mut PgConnection, order: i64) -> Result<()> {
    let actor = outbox::dispatcher(db, order).await?;
    report(db, order, false, None, actor).await
}

/// A limit is for now, so it does not wait for another try once its dispatch
/// stopped: the order fails, and whoever placed it learns that.
pub(super) async fn undelivered(db: &mut PgConnection, order: i64) -> Result<()> {
    let erased: Option<bool> = sqlx::query_scalar(
        "UPDATE gwad.jobs SET state='failed',settled_at=clock_timestamp() WHERE id=$1 AND kind='limit' AND state='pending'
         RETURNING erased_at IS NOT NULL",
    )
    .bind(order)
    .fetch_optional(&mut *db)
    .await?;
    if erased == Some(false) {
        failed(db, order).await?;
    }
    Ok(())
}

async fn report(
    db: &mut PgConnection,
    order: i64,
    confirmed: bool,
    answered: Option<i64>,
    actor: Actor,
) -> Result<()> {
    let Some((gateway, facts)) = facts(db, order).await? else {
        return Ok(());
    };
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let fact = if confirmed {
        facts.confirmed(actor.clone())?
    } else {
        facts.failed(now, actor.clone())?
    };
    outbox::insert(db, Some(gateway), &fact).await?;
    if facts.limit.request.test {
        let at = answered.unwrap_or(now);
        let day = berlin_day(db, Some(at)).await?;
        let fact = facts.tested(confirmed, at, &day, actor)?;
        outbox::insert(db, Some(gateway), &fact).await?;
    }
    Ok(())
}

async fn report_end(
    db: &mut PgConnection,
    order: i64,
    reason: &str,
    at: i64,
    actor: Actor,
) -> Result<()> {
    if let Some((gateway, facts)) = facts(db, order).await? {
        outbox::insert(db, Some(gateway), &facts.ended(reason, at, actor)?).await?;
    }
    Ok(())
}

/// The German calendar day of an instant, or today. German law counts these days.
pub(super) async fn berlin_day(db: &mut PgConnection, at: Option<i64>) -> Result<String> {
    Ok(sqlx::query_scalar(
        "SELECT to_char(COALESCE(to_timestamp($1::bigint),clock_timestamp()) AT TIME ZONE 'Europe/Berlin','YYYY-MM-DD')",
    )
    .bind(at)
    .fetch_one(db)
    .await?)
}

impl Store {
    /// End the limits whose duration is over, at most 32 at a time.
    pub(crate) async fn end_due_limits(&mut self) -> Result<usize> {
        let mut tx = self.db.begin().await?;
        let result = end_due(&mut tx).await;
        if matches!(result, Ok(n) if n > 0) {
            tx.commit().await?;
        } else {
            tx.rollback().await?;
        }
        result
    }
}

async fn end_due(db: &mut PgConnection) -> Result<usize> {
    let due: Vec<(i64, i64)> = sqlx::query_as(
        "UPDATE gwad.limits SET ended_at=ends_at,end_reason='expired' WHERE job_id IN (
             SELECT job_id FROM gwad.limits WHERE ends_at IS NOT NULL AND ended_at IS NULL
             AND to_timestamp(ends_at)<=clock_timestamp() ORDER BY ends_at LIMIT 32 FOR UPDATE SKIP LOCKED)
         RETURNING job_id,ended_at",
    )
    .fetch_all(&mut *db)
    .await?;
    // An event refers to its gateway. An inventory review holds gateways and then
    // takes the outbox lock, so take them in the same order here.
    sqlx::query(
        "SELECT id FROM gwad.gateways WHERE id IN (SELECT gateway_id FROM gwad.limits WHERE job_id=ANY($1))
         ORDER BY recipient FOR KEY SHARE",
    )
    .bind(due.iter().map(|(order, _)| *order).collect::<Vec<_>>())
    .execute(&mut *db)
    .await?;
    for (order, at) in &due {
        report_end(db, *order, "expired", *at, Actor::system()).await?;
    }
    Ok(due.len())
}
