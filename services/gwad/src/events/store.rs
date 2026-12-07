//! Outbox, delivery acknowledgements, inbox and erasure (033).
use super::{
    Actor, CONFIRMED, CONSUMER, Cause, DELIVERY_ACCEPTED, DELIVERY_FAILED, DELIVERY_SUPERSEDED,
    ERASED, Fact, Stored, instant, lookup, recipient_hex,
};
use crate::{Result, store::Kind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use smgw_wan::{transport::Answer, trigger::Refusal};
use sqlx::{PgConnection, Row, postgres::PgRow};

macro_rules! columns {
    () => {
        "o.seq,o.id,o.type,o.partitionkey,o.subject,o.correlationid,o.causationid,
    o.traceparent,o.classification,o.authtype,o.authid,o.data::text AS data,
    to_char(o.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS time"
    };
}

/// Write an event. A fact that already has its event keeps the first one.
///
/// The fact must build into an envelope now, so the transaction that reports
/// it fails instead of the delivery later.
pub(crate) async fn insert(db: &mut PgConnection, fact: &Fact) -> Result<bool> {
    super::envelope(
        "urn:imsys:outbox",
        &Stored {
            seq: 0,
            time: "1970-01-01T00:00:00Z".into(),
            fact: fact.clone(),
        },
    )?;
    let cause = fact.cause.as_ref();
    let inserted = sqlx::query(
        "INSERT INTO gwad.outbox(id,type,partitionkey,subject,correlationid,causationid,traceparent,classification,authtype,authid,data)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11::text::jsonb) ON CONFLICT (id) DO NOTHING",
    )
    .bind(&fact.id)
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
    .execute(db)
    .await?
    .rows_affected();
    Ok(inserted == 1)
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
        time: row.try_get("time")?,
        fact: Fact {
            id: row.try_get("id")?,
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
    let (kind, suffix) = match outcome {
        Outcome::Accepted => (DELIVERY_ACCEPTED, "accepted"),
        Outcome::Failed(refusal) => {
            let reason = if refusal.is_meter_unavailable() {
                "meter-unavailable"
            } else {
                "refused"
            };
            data["reason"] = json!(reason);
            data["refusal"] = json!(refusal.to_string());
            (DELIVERY_FAILED, "failed")
        }
        Outcome::Superseded { successor, reason } => {
            data["successor"] = json!(successor);
            data["reason"] = json!(reason);
            (DELIVERY_SUPERSEDED, "superseded")
        }
    };
    let partitionkey = metering_point.unwrap_or_else(|| format!("gateway:{gateway}"));
    let mut fact = Fact::new(
        kind,
        format!("order-{order}-{suffix}"),
        partitionkey,
        actor,
        data,
    );
    fact.subject = client_reference;
    Ok(fact)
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
        "SELECT g.recipient,j.kind,j.client_reference,j.metering_point,j.first_utc,
           COALESCE($2,(SELECT a.employee FROM gwad.dispatch_attempts a WHERE a.job_id=j.id
                         ORDER BY a.reserved_at DESC LIMIT 1),'local-cli') AS employee
         FROM gwad.jobs j JOIN gwad.gateways g ON g.id=j.gateway_id WHERE j.id=$1",
    )
    .bind(order)
    .bind(employee)
    .fetch_one(&mut *db)
    .await?;
    let fact = order_fact(
        OrderIdentity {
            order,
            gateway: recipient_hex(row.try_get::<&[u8], _>("recipient")?),
            kind: Kind::parse(row.try_get("kind")?).ok_or("invalid persisted order kind")?,
            client_reference: row.try_get("client_reference")?,
            metering_point: row.try_get("metering_point")?,
            first: row.try_get("first_utc")?,
            actor: Actor::user(row.try_get::<String, _>("employee")?),
        },
        outcome.into(),
    )?;
    insert(db, &fact).await?;
    Ok(())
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

/// Drop events older than seven days that every configured subscriber has.
pub(crate) async fn prune(db: &mut PgConnection, subscribers: &[String]) -> Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM gwad.outbox o WHERE o.created_at < clock_timestamp() - interval '7 days'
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
        " FROM gwad.outbox o WHERE o.id=$1"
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
    number: i64,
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
    let mut fact = Fact::new(
        ERASED,
        format!("metering-point-erased-{number}"),
        point.into(),
        request.actor.clone(),
        data,
    );
    fact.cause = request.cause.clone();
    fact
}

/// The confirmation of an inbound erasure.
pub(crate) fn confirmation_fact(
    inbox: i64,
    subject: &Value,
    cause: &Cause,
    sender: &str,
    outcome: &str,
    at: &str,
) -> Fact {
    let partitionkey = subject["id"].as_str().unwrap_or("erasure").to_owned();
    let mut fact = Fact::new(
        CONFIRMED,
        format!("erasure-confirmed-{inbox}"),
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

/// Erase every installation a reference names, with its order snapshots and
/// delivery events, and emit `erasure@1` for each, in the caller's transaction (SR-006).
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
    for installation in installations {
        let gateway: i64 = installation.try_get("gateway_id")?;
        let point: String = installation.try_get("metering_point")?;
        let units: Vec<String> = installation.try_get("units")?;
        let recipient: String = installation.try_get("recipient")?;
        sqlx::query(
            "DELETE FROM gwad.outbox WHERE type LIKE 'de.imsys.gateway.delivery.%' AND data->>'metering_point'=$1",
        )
        .bind(&point)
        .execute(&mut *db)
        .await?;
        let orders = sqlx::query(
            "UPDATE gwad.jobs SET metering_point=NULL,erased_at=clock_timestamp() WHERE metering_point=$1",
        )
        .bind(&point)
        .execute(&mut *db)
        .await?
        .rows_affected();
        sqlx::query("DELETE FROM gwad.installations WHERE gateway_id=$1")
            .bind(gateway)
            .execute(&mut *db)
            .await?;
        let (number, at): (i64, String) = sqlx::query_as(
            "SELECT nextval('gwad.erasures'),
             to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"')",
        )
        .fetch_one(&mut *db)
        .await?;
        insert(
            db,
            &erased_fact(number, &point, &units, &recipient, request, &at),
        )
        .await?;
        erased.push(Erased {
            metering_point: point,
            units,
            orders,
        });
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
    insert(
        db,
        &confirmation_fact(inbox, subject, cause, sender, outcome, &at),
    )
    .await?;
    Ok(())
}
