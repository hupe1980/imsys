//! The inbound event listener: `POST /events` on `events.inbound`.
//!
//! The desk acts on exactly one contract, `erasure@1`, and routes by
//! `dataschema` (G2). Checks run in this order, so nothing unauthenticated is
//! parsed (SR-001, SR-003, SR-008):
//!
//! 1. the body is at most 64 KiB;
//! 2. a configured sender's Standard Webhooks signature verifies, with a
//!    timestamp no more than 300 seconds away;
//! 3. the body is a CloudEvents 1.0 structured event with `id`, `source`,
//!    `type`, `dataschema` and a known `dataclassification`;
//! 4. an event under another `dataschema` is acknowledged and ignored;
//! 5. `data` is a valid `erasure@1` document;
//! 6. `(source, id)` is claimed for the authenticated sender in the erasure's
//!    transaction: a repeat from that sender is acknowledged without effect
//!    (SR-002), the same pair from another sender is refused with `409` (CE-1).
use super::{
    Cause, ERASURE_SCHEMA,
    config::Events,
    store::{self, BASES, Reference, Request, check_reference},
};
use crate::{Result, store::Store};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use gwa_events::{Classification, PersonalData};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Connection, PgPool};
use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Semaphore;

pub(crate) const LIMIT: usize = 64 * 1024;
const TOLERANCE: i64 = 300;
const CONCURRENCY: usize = 8;
const KINDS: [&str; 10] = [
    "party",
    "account",
    "contract",
    "lead",
    "occupancy",
    "job",
    "metering-point",
    "unit",
    "device",
    "other",
];

/// The listener's answer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Reply {
    /// 202 with what happened: `anonymised`, `none-held`, `duplicate` or `ignored`.
    Accepted(&'static str),
    /// A problem, as RFC 9457 details.
    Problem(StatusCode, &'static str),
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        match self {
            Self::Accepted(outcome) => (
                StatusCode::ACCEPTED,
                axum::Json(json!({ "outcome": outcome })),
            )
                .into_response(),
            Self::Problem(status, detail) => (
                status,
                [(header::CONTENT_TYPE, "application/problem+json")],
                json!({
                    "type": "about:blank",
                    "title": status.canonical_reason().unwrap_or("Error"),
                    "status": status.as_u16(),
                    "detail": detail,
                })
                .to_string(),
            )
                .into_response(),
        }
    }
}

fn bad(detail: &'static str) -> Reply {
    Reply::Problem(StatusCode::BAD_REQUEST, detail)
}

/// The sender whose key signed the body, if any (SR-001).
pub(crate) fn authenticate<'a>(
    events: &'a Events,
    headers: &HeaderMap,
    body: &[u8],
    now: i64,
) -> Option<&'a str> {
    // Bound the wire timestamp before the SDK subtracts it from `now`.
    let timestamp: i64 = headers
        .get(standardwebhooks::HEADER_WEBHOOK_TIMESTAMP)?
        .to_str()
        .ok()?
        .parse()
        .ok()?;
    if now.checked_sub(timestamp)?.abs() > TOLERANCE {
        return None;
    }
    events.senders.iter().find_map(|sender| {
        sender
            .keys
            .iter()
            .any(|key| {
                key.webhook()
                    .verify_with_timestamp(body, headers, now)
                    .is_ok()
            })
            .then_some(sender.name.as_str())
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Erasure {
    profile: String,
    #[serde(default)]
    client_reference: Option<String>,
    subject: Reference,
    #[serde(default)]
    also_known_as: Vec<Reference>,
    basis: String,
    erased_at: String,
    // Read for validity only: what the sender keeps is not an instruction, and
    // the confirmation goes to configured subscribers, never to `confirm_to`.
    #[serde(default)]
    #[allow(dead_code)]
    retained: Option<Vec<Value>>,
    #[serde(default)]
    #[allow(dead_code)]
    confirm_to: Option<String>,
    #[serde(default)]
    #[allow(dead_code)]
    extensions: Option<serde_json::Map<String, Value>>,
}

fn text<'a>(event: &'a Value, key: &str, max: usize) -> Option<&'a str> {
    event
        .get(key)?
        .as_str()
        .filter(|v| !v.is_empty() && v.len() <= max)
}

fn valid_reference(reference: &Reference) -> bool {
    KINDS.contains(&reference.kind.as_str())
        && check_reference(&reference.id).is_ok()
        && reference.scheme.as_deref().is_none_or(|s| {
            (1..=32).contains(&s.len())
                && s.as_bytes()[0].is_ascii_lowercase()
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

fn valid_client_reference(value: &str) -> bool {
    (1..=128).contains(&value.len()) && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

fn valid_trace(value: &str) -> bool {
    let parts: Vec<_> = value.split('-').collect();
    parts.len() == 4
        && [2, 32, 16, 2].iter().zip(&parts).all(|(n, p)| {
            p.len() == *n && p.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// Check everything that does not need the database. `Err` is the reply.
fn parse(body: &[u8]) -> std::result::Result<(Value, Option<Erasure>), Reply> {
    let event: Value = serde_json::from_slice(body).map_err(|_| bad("the body is not JSON"))?;
    if !event.is_object() {
        return Err(bad("the body is not a structured CloudEvent"));
    }
    if event.get("specversion").and_then(Value::as_str) != Some("1.0") {
        return Err(bad("specversion must be 1.0"));
    }
    if text(&event, "id", 256).is_none()
        || text(&event, "source", 2048).is_none()
        || text(&event, "type", 256).is_none()
    {
        return Err(bad("id, source and type are required"));
    }
    // CE-6: a receiver rejects an event without classification or with a value
    // the extension does not define, and never assumes a GDPR category.
    event
        .get("dataclassification")
        .and_then(Value::as_str)
        .and_then(|v| v.parse::<Classification>().ok())
        .ok_or(bad("dataclassification is missing or unknown"))?;
    if let Some(regulation) = event.get("dataregulation") {
        if regulation.as_str().is_none_or(str::is_empty) {
            return Err(bad("dataregulation must be a string"));
        }
        event
            .get("datacategory")
            .and_then(Value::as_str)
            .and_then(|v| v.parse::<PersonalData>().ok())
            .ok_or(bad("datacategory is missing or unknown"))?;
    }
    let schema = text(&event, "dataschema", 2048).ok_or(bad("dataschema is required"))?;
    if schema != ERASURE_SCHEMA {
        return Ok((event, None));
    }
    if event
        .get("datacontenttype")
        .is_some_and(|t| t.as_str() != Some("application/json"))
    {
        return Err(bad("erasure data must be application/json"));
    }
    let erasure: Erasure = event
        .get("data")
        .cloned()
        .ok_or(bad("an erasure event needs data"))
        .and_then(|d| serde_json::from_value(d).map_err(|_| bad("data is not erasure@1")))?;
    if erasure.profile != "erasure@1"
        || !BASES.contains(&erasure.basis.as_str())
        || !valid_reference(&erasure.subject)
        || !erasure.also_known_as.iter().all(valid_reference)
        || erasure
            .client_reference
            .as_deref()
            .is_some_and(|r| !valid_client_reference(r))
        || time::OffsetDateTime::parse(
            &erasure.erased_at,
            &time::format_description::well_known::Rfc3339,
        )
        .is_err()
    {
        return Err(bad("data is not erasure@1"));
    }
    Ok((event, Some(erasure)))
}

/// Process one request against the database.
pub(crate) async fn process(
    db: &mut sqlx::PgConnection,
    events: &Events,
    headers: &HeaderMap,
    body: &[u8],
    now: i64,
) -> Result<Reply> {
    if body.len() > LIMIT {
        return Ok(Reply::Problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "the event exceeds 64 KiB",
        ));
    }
    let Some(sender) = authenticate(events, headers, body, now) else {
        return Ok(Reply::Problem(
            StatusCode::UNAUTHORIZED,
            "no configured sender's signature verifies within 300 seconds",
        ));
    };
    let (event, erasure) = match parse(body) {
        Ok(parsed) => parsed,
        Err(reply) => return Ok(reply),
    };
    let Some(erasure) = erasure else {
        return Ok(Reply::Accepted("ignored"));
    };
    let id = event["id"].as_str().expect("checked").to_owned();
    let source = event["source"].as_str().expect("checked");
    let cause = Cause {
        correlationid: text(&event, "correlationid", 256).unwrap_or(&id).to_owned(),
        traceparent: text(&event, "traceparent", 55)
            .filter(|t| valid_trace(t))
            .map(str::to_owned),
        id,
    };
    let mut tx = db.begin().await?;
    let inbox = match store::claim(&mut tx, source, &cause.id, sender).await? {
        store::Claim::New(inbox) => inbox,
        store::Claim::Duplicate => {
            tx.commit().await?;
            return Ok(Reply::Accepted("duplicate"));
        }
        store::Claim::Conflict => {
            tx.rollback().await?;
            eprintln!("gwad: sender {sender} reused another sender's event source and id");
            return Ok(Reply::Problem(
                StatusCode::CONFLICT,
                "another sender already delivered this source and id",
            ));
        }
    };
    let mut references = vec![erasure.subject.clone()];
    references.extend(erasure.also_known_as.iter().cloned());
    let erased = store::erase(
        &mut tx,
        &references,
        &Request {
            basis: &erasure.basis,
            client_reference: erasure.client_reference.as_deref(),
            cause: Some(cause.clone()),
            actor: super::Actor::service(sender),
        },
    )
    .await?;
    // Readings and the binding are gone; the dispatch audit stays, linked to the
    // household only through the metering point's mapping (erasure@1, "Which answer").
    let outcome = if erased.is_empty() {
        "none-held"
    } else {
        "anonymised"
    };
    store::confirm(
        &mut tx,
        inbox,
        &serde_json::to_value(&erasure.subject)?,
        &cause,
        sender,
        outcome,
    )
    .await?;
    tx.commit().await?;
    Ok(Reply::Accepted(outcome))
}

#[derive(Clone)]
struct Inbound {
    events: Arc<Events>,
    pool: PgPool,
    slots: Arc<Semaphore>,
}

async fn receive(State(state): State<Inbound>, headers: HeaderMap, body: Body) -> Reply {
    let Ok(_slot) = state.slots.try_acquire() else {
        return Reply::Problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "too many concurrent events",
        );
    };
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok());
    if declared.is_some_and(|n| n > LIMIT) {
        return Reply::Problem(StatusCode::PAYLOAD_TOO_LARGE, "the event exceeds 64 KiB");
    }
    let work = async {
        let Ok(body) = to_bytes(body, LIMIT).await else {
            return Reply::Problem(StatusCode::PAYLOAD_TOO_LARGE, "the event exceeds 64 KiB");
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs().try_into().unwrap_or(i64::MAX));
        let result = async {
            let mut connection = state.pool.acquire().await?;
            process(&mut connection, &state.events, &headers, &body, now).await
        };
        result.await.unwrap_or_else(|e| {
            eprintln!("gwad: inbound event not processed: {e}");
            Reply::Problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "the desk database is unavailable",
            )
        })
    };
    tokio::time::timeout(Duration::from_secs(10), work)
        .await
        .unwrap_or(Reply::Problem(
            StatusCode::REQUEST_TIMEOUT,
            "the event took too long",
        ))
}

pub(crate) fn router(events: Arc<Events>) -> Result<Router> {
    Ok(Router::new()
        .route("/events", post(receive))
        .layer(axum::extract::DefaultBodyLimit::max(LIMIT))
        .with_state(Inbound {
            events,
            pool: Store::authentication_pool()?,
            slots: Arc::new(Semaphore::new(CONCURRENCY)),
        }))
}

/// Serve the inbound listener until `shutdown` resolves.
pub(crate) async fn serve(
    address: SocketAddr,
    events: Arc<Events>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> Result<()> {
    let listener = tokio::net::TcpListener::bind(address).await?;
    eprintln!("gwad: accepting signed events on http://{address}/events");
    axum::serve(listener, router(events)?)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}
