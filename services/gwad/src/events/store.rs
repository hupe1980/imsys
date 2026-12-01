//! Outbox, delivery acknowledgements, inbox and erasure (033).
use super::{
    CONFIRMED, CONSUMER, Cause, ERASED, Fact, READ_COMPLETED, READ_FAILED, READ_SUPERSEDED, Stored,
    decimal, instant, lookup, recipient_hex,
};
use crate::Result;
use gwa_core::Record;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, Row, postgres::PgRow};

macro_rules! columns {
    () => {
        "o.seq,o.id,o.type,o.partitionkey,o.subject,o.correlationid,o.causationid,
    o.traceparent,o.classification,o.data::text AS data,
    to_char(o.created_at AT TIME ZONE 'UTC','YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') AS time"
    };
}

/// Write an event. A fact that already has its event keeps the first one.
pub(crate) async fn insert(db: &mut PgConnection, fact: &Fact) -> Result<bool> {
    let cause = fact.cause.as_ref();
    let inserted = sqlx::query(
        "INSERT INTO gwad.outbox(id,type,partitionkey,subject,correlationid,causationid,traceparent,classification,data)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9::text::jsonb) ON CONFLICT (id) DO NOTHING",
    )
    .bind(&fact.id)
    .bind(fact.kind.name)
    .bind(&fact.partitionkey)
    .bind(&fact.subject)
    .bind(cause.map(|c| &c.correlationid))
    .bind(cause.map(|c| &c.id))
    .bind(cause.and_then(|c| c.traceparent.as_ref()))
    .bind(fact.classification.as_str())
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
            data: serde_json::from_str(row.try_get("data")?)?,
        },
    })
}

/// What happened to a read.
pub(crate) enum Outcome<'a> {
    Completed(&'a [Record]),
    Failed,
    Superseded { successor: i64, reason: &'a str },
}

/// The identity a read event carries.
pub(crate) struct ReadIdentity {
    pub job: i64,
    pub gateway: String,
    pub client_reference: Option<String>,
    pub metering_point: Option<String>,
    pub first: i64,
}

/// Build a read event. Pure, so the published examples come from the same code.
pub(crate) fn read_fact(read: ReadIdentity, outcome: Outcome<'_>) -> Result<Fact> {
    let ReadIdentity {
        job,
        gateway,
        client_reference,
        metering_point,
        first,
    } = read;
    let mut data = json!({
        "job": job,
        "gateway": gateway,
        "window": {"start": instant(first)?, "end": instant(first + 2700)?, "period_seconds": 900},
    });
    if let Some(reference) = &client_reference {
        data["client_reference"] = json!(reference);
    }
    if let Some(point) = &metering_point {
        data["metering_point"] = json!(point);
    }
    let (kind, suffix) = match outcome {
        Outcome::Completed(records) => {
            let readings = records
                .iter()
                .map(|r| {
                    let mut reading = json!({
                        "reference": instant(r.reference_utc)?,
                        "measured": instant(r.measured_utc)?,
                        "value": decimal(r.coefficient, r.scale),
                        "unit": "Wh",
                    });
                    if let Some(status) = r.meter_status {
                        reading["status"] = json!(status);
                    }
                    Ok(reading)
                })
                .collect::<Result<Vec<_>>>()?;
            data["readings"] = json!(readings);
            (READ_COMPLETED, "completed")
        }
        Outcome::Failed => {
            data["reason"] = json!("meter-unavailable");
            (READ_FAILED, "failed")
        }
        Outcome::Superseded { successor, reason } => {
            data["successor"] = json!(successor);
            data["reason"] = json!(reason);
            (READ_SUPERSEDED, "superseded")
        }
    };
    let partitionkey = metering_point.unwrap_or_else(|| format!("gateway:{gateway}"));
    let mut fact = Fact::new(kind, format!("read-{job}-{suffix}"), partitionkey, data);
    fact.subject = client_reference;
    Ok(fact)
}

/// Record a read's outcome in the transaction that commits it (SR-007).
pub(crate) async fn read_outcome(
    db: &mut PgConnection,
    job: i64,
    outcome: Outcome<'_>,
) -> Result<()> {
    let row = sqlx::query(
        "SELECT g.recipient,j.client_reference,j.metering_point,j.first_utc
         FROM gwad.jobs j JOIN gwad.gateways g ON g.id=j.gateway_id WHERE j.id=$1",
    )
    .bind(job)
    .fetch_one(&mut *db)
    .await?;
    let fact = read_fact(
        ReadIdentity {
            job,
            gateway: recipient_hex(row.try_get::<&[u8], _>("recipient")?),
            client_reference: row.try_get("client_reference")?,
            metering_point: row.try_get("metering_point")?,
            first: row.try_get("first_utc")?,
        },
        outcome,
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
}

/// One erased installation.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Erased {
    pub metering_point: String,
    pub units: Vec<String>,
    pub readings: u64,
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
    outcome: &str,
    at: &str,
) -> Fact {
    let partitionkey = subject["id"].as_str().unwrap_or("erasure").to_owned();
    let mut fact = Fact::new(
        CONFIRMED,
        format!("erasure-confirmed-{inbox}"),
        partitionkey,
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

/// Erase every installation a reference names, with its readings, snapshots and
/// read events, and emit `erasure@1` for each, in the caller's transaction (SR-006).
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
        .filter_map(|id| gwa_core::parse_recipient(id).ok().map(Vec::from))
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
        let readings = sqlx::query(
            "DELETE FROM gwad.records r USING gwad.jobs j WHERE r.job_id=j.id AND j.metering_point=$1",
        )
        .bind(&point)
        .execute(&mut *db)
        .await?
        .rows_affected();
        sqlx::query(
            "DELETE FROM gwad.outbox WHERE type LIKE 'de.imsys.gateway.read.%' AND data->>'metering_point'=$1",
        )
        .bind(&point)
        .execute(&mut *db)
        .await?;
        sqlx::query(
            "UPDATE gwad.jobs SET metering_point=NULL,erased_at=clock_timestamp() WHERE metering_point=$1",
        )
        .bind(&point)
        .execute(&mut *db)
        .await?;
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
            readings,
        });
    }
    Ok(erased)
}

/// Claim an inbound event. `false` means it was processed before (SR-002).
pub(crate) async fn claim(
    db: &mut PgConnection,
    source: &str,
    id: &str,
    sender: &str,
) -> Result<Option<i64>> {
    Ok(sqlx::query_scalar(
        "INSERT INTO gwad.inbox(source,id,sender,outcome) VALUES ($1,$2,$3,'none-held')
         ON CONFLICT (source,id) DO NOTHING RETURNING seq",
    )
    .bind(source)
    .bind(id)
    .bind(sender)
    .fetch_optional(db)
    .await?)
}

/// Answer an inbound erasure and record its outcome.
pub(crate) async fn confirm(
    db: &mut PgConnection,
    inbox: i64,
    subject: &Value,
    cause: &Cause,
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
    insert(db, &confirmation_fact(inbox, subject, cause, outcome, &at)).await?;
    Ok(())
}
