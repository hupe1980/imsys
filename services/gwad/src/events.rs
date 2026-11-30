//! The desk's event catalogue and the one place an envelope is built (033).
//!
//! Every event the desk emits is a row in `gwad.outbox`, written in the
//! transaction that commits the fact it reports. [`envelope`] turns a row into a
//! CloudEvents 1.0 structured event. It takes `dataschema`, `dataclassification`,
//! `dataregulation` and `datacategory` from [`CATALOGUE`], so no handler sets
//! them and an uncatalogued type cannot leave (CE-3, CE-6).
pub(crate) mod config;
pub(crate) mod delivery;
pub(crate) mod inbound;
pub(crate) mod store;
#[cfg(test)]
mod tests;

use crate::Result;
use gwa_events::{Classification, EventType, GDPR, PersonalData};
use serde_json::{Map, Value, json};

/// The umbrella's role contract for erasure, and its confirmation (N6).
pub(crate) const ERASURE_SCHEMA: &str = "urn:open-utility-stack:erasure:1";
pub(crate) const CONFIRMATION_SCHEMA: &str = "urn:open-utility-stack:erasure:1#/$defs/Confirmation";
/// How the desk names itself in an erasure confirmation.
pub(crate) const CONSUMER: &str = "imsys";

/// One catalogued type the desk emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Type {
    pub name: &'static str,
    pub dataschema: &'static str,
    pub classification: Classification,
    pub personal: Option<PersonalData>,
}

const fn own(kind: EventType) -> Type {
    Type {
        name: kind.as_str(),
        dataschema: kind.dataschema(),
        classification: kind.classification(),
        personal: kind.personal_data(),
    }
}

pub(crate) const READ_COMPLETED: Type = own(gwa_events::READ_COMPLETED);
pub(crate) const READ_FAILED: Type = own(gwa_events::READ_FAILED);
pub(crate) const READ_SUPERSEDED: Type = own(gwa_events::READ_SUPERSEDED);
/// The desk erased a household and tells its consumers to do the same.
pub(crate) const ERASED: Type = Type {
    name: "de.imsys.metering-point.erased",
    dataschema: ERASURE_SCHEMA,
    classification: Classification::Confidential,
    personal: Some(PersonalData::Standard),
};
/// The desk's answer to another platform's erasure.
pub(crate) const CONFIRMED: Type = Type {
    name: "de.imsys.erasure.confirmed",
    dataschema: CONFIRMATION_SCHEMA,
    classification: Classification::Confidential,
    personal: Some(PersonalData::Standard),
};

/// Every type the desk can emit. `gwad.outbox.type` accepts exactly these.
pub(crate) const CATALOGUE: [Type; 5] = [
    READ_COMPLETED,
    READ_FAILED,
    READ_SUPERSEDED,
    ERASED,
    CONFIRMED,
];

pub(crate) fn lookup(name: &str) -> Option<Type> {
    CATALOGUE.into_iter().find(|t| t.name == name)
}

/// An event's attributes and data, as the outbox stores them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fact {
    pub id: String,
    pub kind: Type,
    pub partitionkey: String,
    pub subject: Option<String>,
    pub cause: Option<Cause>,
    pub classification: Classification,
    pub data: Value,
}

/// The event that caused another (CE-7, CE-8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Cause {
    pub id: String,
    pub correlationid: String,
    pub traceparent: Option<String>,
}

impl Fact {
    pub(crate) fn new(kind: Type, id: String, partitionkey: String, data: Value) -> Self {
        Self {
            id,
            kind,
            partitionkey,
            subject: None,
            cause: None,
            classification: kind.classification,
            data,
        }
    }
}

/// A stored event: the fact plus its outbox position and creation time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stored {
    pub seq: i64,
    pub time: String,
    pub fact: Fact,
}

/// Assemble the structured CloudEvent for a stored row.
pub(crate) fn envelope(source: &str, row: &Stored) -> Value {
    let fact = &row.fact;
    let mut event = Map::new();
    let mut put = |key: &str, value: Value| {
        event.insert(key.to_owned(), value);
    };
    put("specversion", json!("1.0"));
    put("id", json!(fact.id));
    put("source", json!(source));
    put("type", json!(fact.kind.name));
    put("dataschema", json!(fact.kind.dataschema));
    put("datacontenttype", json!("application/json"));
    put("time", json!(row.time));
    put("partitionkey", json!(fact.partitionkey));
    put(
        "dataclassification",
        json!(fact.classification.max(fact.kind.classification).as_str()),
    );
    if let Some(category) = fact.kind.personal {
        put("dataregulation", json!(GDPR));
        put("datacategory", json!(category.as_str()));
    }
    if let Some(subject) = &fact.subject {
        put("subject", json!(subject));
    }
    if let Some(cause) = &fact.cause {
        put("causationid", json!(cause.id));
        put("correlationid", json!(cause.correlationid));
        if let Some(trace) = &cause.traceparent {
            put("traceparent", json!(trace));
        }
    }
    put("data", fact.data.clone());
    Value::Object(event)
}

/// RFC 3339 in UTC with a `Z` offset (CE-12).
pub(crate) fn instant(unix: i64) -> Result<String> {
    let at = time::OffsetDateTime::from_unix_timestamp(unix)
        .map_err(|_| "instant cannot be represented in RFC 3339")?;
    Ok(at.format(&time::format_description::well_known::Rfc3339)?)
}

/// `coefficient × 10^scale` as an exact decimal string, never rounded.
pub(crate) fn decimal(coefficient: i128, scale: i8) -> String {
    let sign = if coefficient < 0 { "-" } else { "" };
    let digits = coefficient.unsigned_abs().to_string();
    match usize::try_from(-i32::from(scale)) {
        Err(_) if coefficient == 0 => "0".into(),
        Err(_) => format!("{sign}{digits}{}", "0".repeat(scale.unsigned_abs().into())),
        Ok(0) => format!("{sign}{digits}"),
        Ok(places) if digits.len() > places => {
            let (whole, fraction) = digits.split_at(digits.len() - places);
            format!("{sign}{whole}.{fraction}")
        }
        Ok(places) => format!("{sign}0.{}{digits}", "0".repeat(places - digits.len())),
    }
}

/// Lowercase hex of a gateway recipient, as events name it.
pub(crate) fn recipient_hex(recipient: &[u8]) -> String {
    crate::workforce::hex(recipient)
}
