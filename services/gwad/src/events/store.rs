//! Outbox, delivery acknowledgements, inbox and erasure (033).
use super::{
    ALARM_RAISED, Actor, CONFIRMED, CONSUMER, Cause, DELIVERY_ACCEPTED, DELIVERY_FAILED,
    DELIVERY_SUPERSEDED, ERASED, Fact, STATE_CHANGED, Stored, instant, lookup, recipient_hex,
};
use crate::{Result, store::Kind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use smgw_wan::{transport::Answer, trigger::Refusal};
use sqlx::{PgConnection, Row, postgres::PgRow};

macro_rules! columns {
    () => {
        "o.seq,o.id::text AS id,o.type,o.partitionkey,o.subject,o.correlationid,o.causationid,
    o.traceparent,o.classification,o.authtype,o.authid,o.data::text AS data,
    to_char(o.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS time"
    };
}

/// Write an event about `gateway`, or about none; the database gives it its UUIDv7.
///
/// Writers queue on one transaction lock, so events appear in `seq` order and
/// none turns up behind a cursor the feed already handed out. Write events
/// last: the lock is held until the transaction ends.
///
/// The fact must build into an envelope now, so the transaction that reports
/// it fails instead of the delivery later.
pub(crate) async fn insert(db: &mut PgConnection, gateway: Option<i64>, fact: &Fact) -> Result<()> {
    super::envelope(
        "urn:imsys:outbox",
        &Stored {
            seq: 0,
            id: "00000000-0000-7000-8000-000000000000".into(),
            time: "1970-01-01T00:00:00Z".into(),
            fact: fact.clone(),
        },
    )?;
    sqlx::query("SELECT pg_advisory_xact_lock(1196904772, 2)")
        .execute(&mut *db)
        .await?;
    let cause = fact.cause.as_ref();
    sqlx::query(
        "INSERT INTO gwad.outbox(type,partitionkey,subject,correlationid,causationid,traceparent,classification,authtype,authid,data,gateway_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10::text::jsonb,$11)",
    )
    .bind(fact.kind.name)
    .bind(&fact.partitionkey)
    .bind(&fact.subject)
    .bind(cause.map(|c| &c.correlationid))
    .bind(cause.map(|c| &c.id))
    .bind(cause.and_then(|c| c.traceparent.as_ref()))
    .bind(fact.classification.as_str())
    .bind(fact.actor.authtype.as_str())
    .bind(&fact.actor.authid)
    .bind(fact.data.to_string())
    .bind(gateway)
    .execute(db)
    .await?;
    Ok(())
}

fn stored(row: &PgRow) -> Result<Stored> {
    let kind = lookup(row.try_get("type")?).ok_or("outbox holds an uncatalogued type")?;
    let correlationid: Option<String> = row.try_get("correlationid")?;
    let cause = match (
        row.try_get::<Option<String>, _>("causationid")?,
        correlationid,
    ) {
        (Some(id), Some(correlationid)) => Some(Cause {
            id,
            correlationid,
            traceparent: row.try_get("traceparent")?,
        }),
        _ => None,
    };
    Ok(Stored {
        seq: row.try_get("seq")?,
        id: row.try_get("id")?,
        time: row.try_get("time")?,
        fact: Fact {
            kind,
            partitionkey: row.try_get("partitionkey")?,
            subject: row.try_get("subject")?,
            cause,
            classification: row
                .try_get::<&str, _>("classification")?
                .parse()
                .map_err(|_| "outbox holds an unknown classification")?,
            actor: Actor::from_row(row.try_get("authtype")?, row.try_get("authid")?)?,
            data: serde_json::from_str(row.try_get("data")?)?,
        },
    })
}

/// What happened to an order.
pub(crate) enum Outcome<'a> {
    Accepted,
    Failed(&'a Refusal),
    Superseded { successor: i64, reason: &'a str },
}

impl<'a> From<&'a Answer> for Outcome<'a> {
    fn from(answer: &'a Answer) -> Self {
        match answer {
            Answer::Accepted => Outcome::Accepted,
            Answer::Refused(refusal) => Outcome::Failed(refusal),
        }
    }
}

/// The identity a delivery event carries.
pub(crate) struct OrderIdentity {
    pub order: i64,
    pub gateway: String,
    pub kind: Kind,
    pub client_reference: Option<String>,
    pub metering_point: Option<String>,
    pub first: i64,
    pub actor: Actor,
}

/// Build a delivery event. Pure, so the published examples come from the same code.
pub(crate) fn order_fact(identity: OrderIdentity, outcome: Outcome<'_>) -> Result<Fact> {
    let OrderIdentity {
        order,
        gateway,
        kind,
        client_reference,
        metering_point,
        first,
        actor,
    } = identity;
    let mut data = json!({
        "order": order,
        "gateway": gateway,
        "kind": kind.as_str(),
        "window": {"start": instant(first)?, "end": instant(first + 2700)?, "period_seconds": 900},
    });
    if let Some(reference) = &client_reference {
        data["client_reference"] = json!(reference);
    }
    if let Some(point) = &metering_point {
        data["metering_point"] = json!(point);
    }
    let kind = match outcome {
        Outcome::Accepted => DELIVERY_ACCEPTED,
        Outcome::Failed(refusal) => {
            let reason = if refusal.is_meter_unavailable() {
                "meter-unavailable"
            } else {
                "refused"
            };
            data["reason"] = json!(reason);
            data["refusal"] = json!(refusal.to_string());
            DELIVERY_FAILED
        }
        Outcome::Superseded { successor, reason } => {
            data["successor"] = json!(successor);
            data["reason"] = json!(reason);
            DELIVERY_SUPERSEDED
        }
    };
    let partitionkey = metering_point.unwrap_or_else(|| format!("gateway:{gateway}"));
    let mut fact = Fact::new(kind, partitionkey, actor, data);
    fact.subject = client_reference;
    Ok(fact)
}

/// Who caused an order's outcome: the principal whose dispatch made the last
/// wake-up attempt, or else asked for one (CE-10).
pub(crate) async fn dispatcher(db: &mut PgConnection, order: i64) -> Result<Actor> {
    let (name, account): (String, bool) = sqlx::query_as(
        "SELECT p.employee,p.kind='service_account' FROM gwad.principals p WHERE p.employee=COALESCE(
             (SELECT employee FROM gwad.dispatch_attempts WHERE job_id=$1 ORDER BY reserved_at DESC LIMIT 1),
             (SELECT employee FROM gwad.dispatch_receipts WHERE job_id=$1 ORDER BY number DESC LIMIT 1),
             'local-cli')",
    )
    .bind(order)
    .fetch_one(db)
    .await?;
    Ok(if account {
        Actor::service(name)
    } else {
        Actor::user(name)
    })
}

/// Record an order's outcome in the transaction that commits it (SR-007).
///
/// `employee` is who caused it; without one, the employee whose dispatch made
/// the last wake-up attempt (CE-10).
pub(crate) async fn order_outcome<'a>(
    db: &mut PgConnection,
    order: i64,
    outcome: impl Into<Outcome<'a>>,
    employee: Option<&str>,
) -> Result<()> {
    let row = sqlx::query(
        "SELECT j.gateway_id,g.recipient,j.kind,j.client_reference,j.metering_point,j.first_utc,
           COALESCE($2,(SELECT a.employee FROM gwad.dispatch_attempts a WHERE a.job_id=j.id
                         ORDER BY a.reserved_at DESC LIMIT 1),'local-cli') AS employee
         FROM gwad.jobs j JOIN gwad.gateways g ON g.id=j.gateway_id WHERE j.id=$1",
    )
    .bind(order)
    .bind(employee)
    .fetch_one(&mut *db)
    .await?;
    let kind = Kind::parse(row.try_get("kind")?).ok_or("invalid persisted order kind")?;
    if !kind.delivers() {
        return Ok(());
    }
    let fact = order_fact(
        OrderIdentity {
            order,
            gateway: recipient_hex(row.try_get::<&[u8], _>("recipient")?),
            kind,
            client_reference: row.try_get("client_reference")?,
            metering_point: row.try_get("metering_point")?,
            first: row.try_get("first_utc")?,
            actor: Actor::user(row.try_get::<String, _>("employee")?),
        },
        outcome.into(),
    )?;
    insert(db, row.try_get("gateway_id")?, &fact).await
}

/// What the desk holds about a gateway.
pub(crate) struct GatewayFacts {
    pub recipient: [u8; 9],
    pub revision: i64,
    pub active: bool,
    pub tr_edition: String,
    pub tr_certificate: Option<String>,
    pub certificate_expires: String,
    pub last_contact: Option<String>,
    /// The last state read and when.
    pub state: Option<(String, Value)>,
}

/// The gateway's full state. It names no metering point, so a consumer that
/// keeps only the latest event per gateway holds no household link.
pub(crate) fn state_fact(facts: &GatewayFacts, actor: Actor) -> Fact {
    let gateway = recipient_hex(&facts.recipient);
    let mut data = json!({
        "gateway": gateway,
        "identification": smgw_wan::identification(&facts.recipient),
        "revision": facts.revision,
        "active": facts.active,
        "tr_edition": facts.tr_edition,
        "certificate_expires": facts.certificate_expires,
    });
    if let Some(certificate) = &facts.tr_certificate {
        data["tr_certificate"] = json!(certificate);
    }
    if let Some(at) = &facts.last_contact {
        data["last_contact"] = json!(at);
    }
    if let Some((at, state)) = &facts.state {
        data["state"] = state.clone();
        data["state"]["read_at"] = json!(at);
    }
    Fact::new(STATE_CHANGED, format!("gateway:{gateway}"), actor, data)
}

/// Report a gateway's full state in the transaction that changed it.
pub(crate) async fn state_changed(
    db: &mut PgConnection,
    gateway: i64,
    actor: &Actor,
) -> Result<()> {
    let row = sqlx::query(
        "SELECT g.recipient,r.revision,r.active,r.tr_edition,r.tr_certificate,s.state::text AS state,
           to_char(r.certificate_expires AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS certificate_expires,
           to_char(g.last_contact AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS last_contact,
           to_char(s.read_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS read_at
         FROM gwad.gateways g JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
         LEFT JOIN gwad.gateway_state s ON s.gateway_id=g.id WHERE g.id=$1",
    )
    .bind(gateway)
    .fetch_one(&mut *db)
    .await?;
    let state = match row.try_get::<Option<&str>, _>("state")? {
        Some(state) => Some((row.try_get("read_at")?, serde_json::from_str(state)?)),
        None => None,
    };
    let facts = GatewayFacts {
        recipient: row.try_get::<&[u8], _>("recipient")?.try_into()?,
        revision: row.try_get("revision")?,
        active: row.try_get("active")?,
        tr_edition: row.try_get("tr_edition")?,
        tr_certificate: row.try_get("tr_certificate")?,
        certificate_expires: row.try_get("certificate_expires")?,
        last_contact: row.try_get("last_contact")?,
        state,
    };
    insert(db, Some(gateway), &state_fact(&facts, actor.clone())).await
}

/// An alarm as its event carries it.
pub(crate) struct AlarmFacts {
    pub id: i64,
    pub recipient: [u8; 9],
    pub source: String,
    /// The log entry's code and number; a clock alarm has none.
    pub entry: Option<(String, i64)>,
    pub occurred_at: i64,
}

pub(crate) fn alarm_fact(alarm: &AlarmFacts, actor: Actor) -> Result<Fact> {
    let gateway = recipient_hex(&alarm.recipient);
    let mut data = json!({
        "alarm": alarm.id,
        "gateway": gateway,
        "identification": smgw_wan::identification(&alarm.recipient),
        "source": alarm.source,
        "occurred_at": instant(alarm.occurred_at)?,
    });
    if let Some((code, sequence)) = &alarm.entry {
        data["code"] = json!(code);
        data["sequence"] = json!(sequence);
    }
    Ok(Fact::new(
        ALARM_RAISED,
        format!("gateway:{gateway}"),
        actor,
        data,
    ))
}

pub(crate) async fn alarm_raised(db: &mut PgConnection, alarm: i64, actor: &Actor) -> Result<()> {
    let row = sqlx::query(
        "SELECT a.gateway_id,g.recipient,a.source,a.code,a.sequence,a.occurred_at
         FROM gwad.alarms a JOIN gwad.gateways g ON g.id=a.gateway_id WHERE a.id=$1",
    )
    .bind(alarm)
    .fetch_one(&mut *db)
    .await?;
    let facts = AlarmFacts {
        id: alarm,
        recipient: row.try_get::<&[u8], _>("recipient")?.try_into()?,
        source: row.try_get("source")?,
        entry: row
            .try_get::<Option<String>, _>("code")?
            .zip(row.try_get("sequence")?),
        occurred_at: row.try_get("occurred_at")?,
    };
    insert(
        db,
        row.try_get("gateway_id")?,
        &alarm_fact(&facts, actor.clone())?,
    )
    .await
}

/// Events after `cursor`, oldest first, that the credential's grant covers:
/// those of its gateways, and those naming no gateway for an all-fleet grant.
/// `None` when the desk no longer holds the cursor's event.
pub(crate) async fn feed(
    db: &mut PgConnection,
    credential: &[u8],
    cursor: Option<&str>,
    limit: i64,
) -> Result<Option<Vec<Stored>>> {
    let after: i64 = match cursor {
        None => 0,
        Some(id) => {
            let seq = sqlx::query_scalar("SELECT seq FROM gwad.outbox WHERE id::text=$1")
                .bind(id)
                .fetch_optional(&mut *db)
                .await?;
            match seq {
                Some(seq) => seq,
                None => return Ok(None),
            }
        }
    };
    sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM gwad.outbox o WHERE o.seq>$1 AND CASE WHEN o.gateway_id IS NULL
            THEN EXISTS(SELECT FROM gwad.operators p JOIN gwad.credentials c USING(employee)
                WHERE c.digest=$2 AND p.all_gateways AND p.expires_at>statement_timestamp()
                  AND c.expires_at>statement_timestamp())
            ELSE EXISTS(SELECT FROM gwad.visible_recipients a JOIN gwad.gateways g ON g.recipient=a.recipient
                WHERE a.digest=$2 AND g.id=o.gateway_id) END
         ORDER BY o.seq LIMIT $3"
    ))
    .bind(after)
    .bind(credential)
    .bind(limit)
    .fetch_all(db)
    .await?
    .iter()
    .map(stored)
    .collect::<Result<_>>()
    .map(Some)
}

/// The oldest event a subscriber has not acknowledged.
pub(crate) async fn next_pending(
    db: &mut PgConnection,
    subscriber: &str,
) -> Result<Option<Stored>> {
    sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM gwad.outbox o WHERE NOT EXISTS
         (SELECT FROM gwad.deliveries d WHERE d.subscriber=$1 AND d.seq=o.seq) ORDER BY o.seq LIMIT 1"
    ))
    .bind(subscriber)
    .fetch_optional(db)
    .await?
    .as_ref()
    .map(stored)
    .transpose()
}

pub(crate) async fn acknowledge(db: &mut PgConnection, subscriber: &str, seq: i64) -> Result<()> {
    sqlx::query(
        "INSERT INTO gwad.deliveries(subscriber,seq) VALUES ($1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(subscriber)
    .bind(seq)
    .execute(db)
    .await?;
    Ok(())
}

/// Drop events older than seven days that every configured subscriber has. The
/// newest event stays, so a feed consumer that is up to date keeps its cursor.
pub(crate) async fn prune(db: &mut PgConnection, subscribers: &[String]) -> Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM gwad.outbox o WHERE o.created_at < clock_timestamp() - interval '7 days'
         AND o.seq < (SELECT max(seq) FROM gwad.outbox)
         AND (SELECT count(*) FROM gwad.deliveries d WHERE d.seq=o.seq AND d.subscriber=ANY($1)) = cardinality($1::text[])",
    )
    .bind(subscribers)
    .execute(db)
    .await?
    .rows_affected())
}

/// Events in outbox order with the subscribers that acknowledged each.
pub(crate) async fn list(db: &mut PgConnection, limit: i64) -> Result<Vec<(Stored, Vec<String>)>> {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        ", ARRAY(SELECT d.subscriber FROM gwad.deliveries d WHERE d.seq=o.seq ORDER BY 1) AS delivered
         FROM gwad.outbox o ORDER BY o.seq DESC LIMIT $1"
    ))
    .bind(limit)
    .fetch_all(db)
    .await?;
    let mut events = rows
        .iter()
        .map(|row| Ok((stored(row)?, row.try_get("delivered")?)))
        .collect::<Result<Vec<_>>>()?;
    events.reverse();
    Ok(events)
}

pub(crate) async fn find(db: &mut PgConnection, id: &str) -> Result<Option<Stored>> {
    sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM gwad.outbox o WHERE o.id::text=$1"
    ))
    .bind(id)
    .fetch_optional(db)
    .await?
    .as_ref()
    .map(stored)
    .transpose()
}

/// A reference to a person, as `erasure@1` carries it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reference {
    pub kind: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheme: Option<String>,
}

/// Why an erasure happens, as `erasure@1` enumerates it.
pub(crate) const BASES: [&str; 6] = [
    "request",
    "retention-ended",
    "consent-withdrawn",
    "objection",
    "order",
    "other",
];

/// Check a metering point or unit reference: 1–160 bytes, not blank, no controls.
pub(crate) fn check_reference(id: &str) -> Result<()> {
    if id.is_empty() || id.len() > 160 || id.trim().is_empty() || id.chars().any(char::is_control) {
        return Err(
            "references must be 1–160 bytes, not blank and free of control characters".into(),
        );
    }
    Ok(())
}

pub(crate) struct Request<'a> {
    pub basis: &'a str,
    pub client_reference: Option<&'a str>,
    pub cause: Option<Cause>,
    pub actor: Actor,
}

/// One erased installation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Erased {
    pub metering_point: String,
    pub units: Vec<String>,
    /// Orders whose metering-point snapshot was cleared.
    pub orders: u64,
}

/// The `erasure@1` event for one erased installation.
pub(crate) fn erased_fact(
    point: &str,
    units: &[String],
    gateway: &str,
    request: &Request<'_>,
    at: &str,
) -> Fact {
    let mut data = json!({
        "profile": "erasure@1",
        "subject": {"kind": "metering-point", "id": point},
        "basis": request.basis,
        "erased_at": at,
    });
    // Read events name the gateway by its recipient, so consumers may have filed
    // the household under it.
    data["also_known_as"] = units
        .iter()
        .map(|u| json!({"kind": "unit", "id": u}))
        .chain([json!({"kind": "device", "id": gateway})])
        .collect();
    if let Some(reference) = request.client_reference {
        data["client_reference"] = json!(reference);
    }
    let mut fact = Fact::new(ERASED, point.into(), request.actor.clone(), data);
    fact.cause = request.cause.clone();
    fact
}

/// The confirmation of an inbound erasure.
pub(crate) fn confirmation_fact(
    subject: &Value,
    cause: &Cause,
    sender: &str,
    outcome: &str,
    at: &str,
) -> Fact {
    let partitionkey = subject["id"].as_str().unwrap_or("erasure").to_owned();
    let mut fact = Fact::new(
        CONFIRMED,
        partitionkey,
        Actor::service(sender),
        json!({
            "profile": "erasure@1",
            "subject": subject,
            "erasure": cause.id,
            "consumer": CONSUMER,
            "done_at": at,
            "outcome": outcome,
        }),
    );
    fact.cause = Some(cause.clone());
    fact
}

/// Erase every installation a reference names, with its order snapshots, its
/// limits, its delivery, limit, state and alarm events, and what its gateway reported about the
/// household, and emit `erasure@1` for each, in the caller's transaction (SR-006).
pub(crate) async fn erase(
    db: &mut PgConnection,
    references: &[Reference],
    request: &Request<'_>,
) -> Result<Vec<Erased>> {
    if !BASES.contains(&request.basis) {
        return Err(
            "basis must be request, retention-ended, consent-withdrawn, objection, order or other"
                .into(),
        );
    }
    let pick = |kind: &str| -> Vec<String> {
        references
            .iter()
            .filter(|r| r.kind == kind)
            .map(|r| r.id.clone())
            .collect()
    };
    // A device reference names a gateway by its recipient: 18 hex digits, any case.
    let devices: Vec<Vec<u8>> = pick("device")
        .iter()
        .filter_map(|id| smgw_wan::parse_recipient(id).ok().map(Vec::from))
        .collect();
    let installations = sqlx::query(
        "SELECT i.gateway_id,i.metering_point,i.units,encode(g.recipient,'hex') AS recipient
         FROM gwad.installations i
         JOIN gwad.gateways g ON g.id=i.gateway_id
         WHERE i.metering_point=ANY($1) OR i.units && $2::text[] OR g.recipient=ANY($3)
         ORDER BY i.gateway_id FOR UPDATE OF i",
    )
    .bind(pick("metering-point"))
    .bind(pick("unit"))
    .bind(devices)
    .fetch_all(&mut *db)
    .await?;
    let mut erased = Vec::new();
    let mut notices = Vec::new();
    for installation in installations {
        let gateway: i64 = installation.try_get("gateway_id")?;
        let point: String = installation.try_get("metering_point")?;
        let units: Vec<String> = installation.try_get("units")?;
        let recipient: String = installation.try_get("recipient")?;
        // The identified meters, log arguments and alarm notes can name the
        // household. Codes and numbers stay, so a later fetch cannot bring the
        // arguments back.
        for clear in [
            "UPDATE gwad.gateway_state SET state=state-'meters' WHERE gateway_id=$1",
            "UPDATE gwad.alarms SET note=NULL WHERE gateway_id=$1",
            // A read in flight must not store them again after this commits.
            "UPDATE gwad.jobs SET erased_at=clock_timestamp() WHERE gateway_id=$1 AND state='pending'
             AND erased_at IS NULL AND metering_point IS NULL AND kind NOT IN ('historic','on_demand')",
        ] {
            sqlx::query(clear).bind(gateway).execute(&mut *db).await?;
        }
        let orders: Vec<i64> = sqlx::query_scalar(
            "UPDATE gwad.jobs SET metering_point=NULL,erased_at=clock_timestamp()
             WHERE metering_point=$1 RETURNING id",
        )
        .bind(&point)
        .fetch_all(&mut *db)
        .await?;
        sqlx::query("DELETE FROM gwad.limits WHERE job_id=ANY($1)")
            .bind(&orders)
            .execute(&mut *db)
            .await?;
        // After the orders, so that the entries of one that was just ending are in it.
        sqlx::query("UPDATE gwad.gateway_log SET arguments='[]' WHERE gateway_id=$1")
            .bind(gateway)
            .execute(&mut *db)
            .await?;
        // The events go last: the updates above waited for every transaction that
        // was reporting on this household, and nothing reports on it afterwards.
        sqlx::query(
            "DELETE FROM gwad.outbox WHERE data->>'metering_point'=$1
             OR (gateway_id=$2 AND type IN ('de.imsys.gateway.state.changed','de.imsys.gateway.alarm.raised'))",
        )
        .bind(&point)
        .bind(gateway)
        .execute(&mut *db)
        .await?;
        sqlx::query("DELETE FROM gwad.installations WHERE gateway_id=$1")
            .bind(gateway)
            .execute(&mut *db)
            .await?;
        let at: String = sqlx::query_scalar(
            "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
        )
        .fetch_one(&mut *db)
        .await?;
        notices.push(erased_fact(&point, &units, &recipient, request, &at));
        erased.push(Erased {
            metering_point: point,
            units,
            orders: orders.len() as u64,
        });
    }
    for notice in &notices {
        insert(db, None, notice).await?;
    }
    Ok(erased)
}

/// Claim an inbound event. `false` means it was processed before (SR-002).
/// What claiming an inbound event's (`source`, `id`) found.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Claim {
    /// First delivery: its inbox sequence number.
    New(i64),
    /// This sender delivered it before; acknowledge without effect.
    Duplicate,
    /// Another sender holds the pair: refuse it (CE-1, `409`).
    Conflict,
}

/// Claim `(source, id)` for `sender` in the caller's transaction.
pub(crate) async fn claim(
    db: &mut PgConnection,
    source: &str,
    id: &str,
    sender: &str,
) -> Result<Claim> {
    let claimed: Option<i64> = sqlx::query_scalar(
        "INSERT INTO gwad.inbox(sender,source,id,outcome) VALUES ($1,$2,$3,'none-held')
         ON CONFLICT DO NOTHING RETURNING seq",
    )
    .bind(sender)
    .bind(source)
    .bind(id)
    .fetch_optional(&mut *db)
    .await?;
    if let Some(seq) = claimed {
        return Ok(Claim::New(seq));
    }
    let holder: String =
        sqlx::query_scalar("SELECT sender FROM gwad.inbox WHERE source=$1 AND id=$2")
            .bind(source)
            .bind(id)
            .fetch_one(&mut *db)
            .await?;
    Ok(if holder == sender {
        Claim::Duplicate
    } else {
        Claim::Conflict
    })
}

/// Answer an inbound erasure and record its outcome.
pub(crate) async fn confirm(
    db: &mut PgConnection,
    inbox: i64,
    subject: &Value,
    cause: &Cause,
    sender: &str,
    outcome: &str,
) -> Result<()> {
    sqlx::query("UPDATE gwad.inbox SET outcome=$2 WHERE seq=$1")
        .bind(inbox)
        .bind(outcome)
        .execute(&mut *db)
        .await?;
    let at: String = sqlx::query_scalar(
        "SELECT to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
    )
    .fetch_one(&mut *db)
    .await?;
    let fact = confirmation_fact(subject, cause, sender, outcome, &at);
    insert(db, None, &fact).await
}
