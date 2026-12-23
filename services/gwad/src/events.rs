//! The desk's event catalogue and the one place an envelope is built (033).
//!
//! Every event the desk emits is a row in `gwad.outbox`, written in the
//! transaction that commits the fact it reports. [`envelope`] turns a row into a
//! CloudEvents 1.0 structured event through `gwa_events::envelope`, which
//! takes `dataschema`, `dataclassification`, `dataregulation` and
//! `datacategory` from [`CATALOGUE`] and requires the partition key and the
//! actor, so no handler sets or forgets them and an uncatalogued type cannot
//! leave (CE-3, CE-5, CE-6, CE-10).
pub(crate) mod config;
pub(crate) mod delivery;
pub(crate) mod inbound;
pub(crate) mod store;
#[cfg(test)]
mod tests;

use crate::Result;
use gwa_events::{
    Classification, EventType, PersonalData,
    envelope::{self as ce, AuthType, Catalogued},
};
use serde_json::Value;

/// The umbrella's role contract for erasure, and its confirmation (N6).
pub(crate) const ERASURE_SCHEMA: &str = "urn:open-utility-stack:erasure:1";
pub(crate) const CONFIRMATION_SCHEMA: &str = "urn:open-utility-stack:erasure:1:confirmation";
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

impl Catalogued for Type {
    fn name(self) -> &'static str {
        self.name
    }
    fn dataschema(self) -> &'static str {
        self.dataschema
    }
    fn classification(self) -> Classification {
        self.classification
    }
    fn personal_data(self) -> Option<PersonalData> {
        self.personal
    }
}

const fn own(kind: EventType) -> Type {
    Type {
        name: kind.as_str(),
        dataschema: kind.dataschema(),
        classification: kind.classification(),
        personal: kind.personal_data(),
    }
}

pub(crate) const DELIVERY_ACCEPTED: Type = own(gwa_events::DELIVERY_ACCEPTED);
pub(crate) const DELIVERY_FAILED: Type = own(gwa_events::DELIVERY_FAILED);
pub(crate) const DELIVERY_SUPERSEDED: Type = own(gwa_events::DELIVERY_SUPERSEDED);
pub(crate) const ALARM_RAISED: Type = own(gwa_events::ALARM_RAISED);
pub(crate) const LIMIT_CONFIRMED: Type = own(gwa_events::LIMIT_CONFIRMED);
pub(crate) const LIMIT_FAILED: Type = own(gwa_events::LIMIT_FAILED);
pub(crate) const LIMIT_ENDED: Type = own(gwa_events::LIMIT_ENDED);
pub(crate) const CONTROL_PATH_TESTED: Type = own(gwa_events::CONTROL_PATH_TESTED);
pub(crate) const STATE_CHANGED: Type = own(gwa_events::STATE_CHANGED);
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
pub(crate) const CATALOGUE: [Type; 11] = [
    DELIVERY_ACCEPTED,
    DELIVERY_FAILED,
    DELIVERY_SUPERSEDED,
    ALARM_RAISED,
    STATE_CHANGED,
    LIMIT_CONFIRMED,
    LIMIT_FAILED,
    LIMIT_ENDED,
    CONTROL_PATH_TESTED,
    ERASED,
    CONFIRMED,
];

pub(crate) fn lookup(name: &str) -> Option<Type> {
    CATALOGUE.into_iter().find(|t| t.name == name)
}

/// Who caused an event (CE-10).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Actor {
    pub authtype: AuthType,
    pub authid: String,
}

impl Actor {
    /// An employee, at the desk or its command line.
    pub(crate) fn user(employee: impl Into<String>) -> Self {
        Self {
            authtype: AuthType::User,
            authid: employee.into(),
        }
    }

    /// A configured sender whose event caused this one.
    pub(crate) fn service(sender: impl Into<String>) -> Self {
        Self {
            authtype: AuthType::ServiceAccount,
            authid: sender.into(),
        }
    }

    /// The desk itself, when time alone ended a limit.
    pub(crate) fn system() -> Self {
        Self {
            authtype: AuthType::System,
            authid: "gwad".into(),
        }
    }

    pub(crate) fn from_row(authtype: &str, authid: String) -> Result<Self> {
        let authtype = match authtype {
            "user" => AuthType::User,
            "service_account" => AuthType::ServiceAccount,
            "system" => AuthType::System,
            _ => return Err("outbox holds an unknown authtype".into()),
        };
        Ok(Self { authtype, authid })
    }
}

/// An event's attributes and data, as the outbox stores them.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Fact {
    pub kind: Type,
    pub partitionkey: String,
    pub subject: Option<String>,
    pub cause: Option<Cause>,
    pub classification: Classification,
    pub actor: Actor,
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
    pub(crate) fn new(kind: Type, partitionkey: String, actor: Actor, data: Value) -> Self {
        Self {
            kind,
            partitionkey,
            subject: None,
            cause: None,
            classification: kind.classification,
            actor,
            data,
        }
    }
}

/// A stored event: the fact plus its outbox position, UUIDv7 and creation time.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stored {
    pub seq: i64,
    pub id: String,
    pub time: String,
    pub fact: Fact,
}

/// Assemble the structured CloudEvent for a stored row.
pub(crate) fn envelope(source: &str, row: &Stored) -> Result<Value> {
    let fact = &row.fact;
    let event = ce::build(
        fact.kind,
        &ce::Envelope {
            id: &row.id,
            source,
            time: &row.time,
            partitionkey: &fact.partitionkey,
            actor: ce::Actor {
                authtype: fact.actor.authtype,
                authid: &fact.actor.authid,
            },
            subject: fact.subject.as_deref(),
            cause: fact.cause.as_ref().map(|c| ce::Cause {
                causationid: &c.id,
                correlationid: &c.correlationid,
                traceparent: c.traceparent.as_deref(),
            }),
            classification: Some(fact.classification.max(fact.kind.classification)),
        },
        &fact.data,
    )
    .map_err(|refusal| format!("event {} cannot be sent: {refusal}", row.id))?;
    Ok(serde_json::from_slice(&ce::to_vec(&event))?)
}

/// RFC 3339 in UTC with a `Z` offset (CE-12).
pub(crate) fn instant(unix: i64) -> Result<String> {
    let at = time::OffsetDateTime::from_unix_timestamp(unix)
        .map_err(|_| "instant cannot be represented in RFC 3339")?;
    Ok(at.format(&time::format_description::well_known::Rfc3339)?)
}

/// Lowercase hex of a gateway recipient, as events name it.
pub(crate) fn recipient_hex(recipient: &[u8]) -> String {
    crate::workforce::hex(recipient)
}
