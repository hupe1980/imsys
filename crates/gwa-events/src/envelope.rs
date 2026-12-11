//! Whole events: built by a sender, opened by a receiver, on
//! [`cloudevents-kit`](cloudevents_kit).
//!
//! [`build`] takes what the conventions require of every imsys event as
//! arguments, so none can be forgotten: the `partitionkey` (CE-5), the actor
//! (`authtype`, `authid`, CE-10), and the classification, which comes from the
//! type and may only be raised (CE-6). `dataschema` (CE-3) comes from the type.
//! [`open_as`] is the receiver's side: it refuses an event of another type or
//! schema, without `time` or `partitionkey`, or classified below the type's
//! default.
//!
//! ```
//! use gwa_events::envelope::{self, Actor, Envelope};
//! use gwa_events::{DELIVERY_FAILED, payload::{DeliveryFailed, FailureReason, Kind, Order, Window}};
//!
//! let data = DeliveryFailed {
//!     order: Order {
//!         order: 43,
//!         gateway: "0e5453540000000001".into(),
//!         kind: Kind::Historic,
//!         window: Window {
//!             start: "2026-11-30T09:00:00Z".into(),
//!             end: "2026-11-30T09:45:00Z".into(),
//!             period_seconds: 900,
//!         },
//!         client_reference: None,
//!         metering_point: Some("DE0001234567890123456789012345678".into()),
//!     },
//!     reason: FailureReason::MeterUnavailable,
//!     refusal: "TST.1.0".into(),
//! };
//! let event = envelope::build(DELIVERY_FAILED, &Envelope {
//!     id: "0193a1b2-0002-7e4f-8a9b-0c1d2e3f4a5b",
//!     source: "https://gwa.example/tenants/lab/imsys",
//!     time: "2026-11-30T09:46:00Z",
//!     partitionkey: "DE0001234567890123456789012345678",
//!     actor: Actor::user("e-1042"),
//!     subject: None,
//!     cause: None,
//!     classification: None,
//! }, &data)?;
//!
//! let bytes = envelope::to_vec(&event);
//! let opened = envelope::open_as(DELIVERY_FAILED, &bytes)?;
//! let back: DeliveryFailed = opened.data_as()?;
//! assert_eq!(back, data);
//! # Ok::<(), envelope::Refusal>(())
//! ```
use crate::{Classification, EventType, GDPR, PREFIX, PersonalData};
use alloc::{boxed::Box, vec::Vec};
use cloudevents_kit::Data;
use serde::Serialize;

pub use cloudevents_kit::{Event, Refusal};

/// What an envelope takes its attributes from: a type of the catalogue, or a
/// [`RoleEvent`] a service declares.
pub trait Catalogued: Copy {
    /// The CloudEvents `type`.
    fn name(self) -> &'static str;
    /// The CloudEvents `dataschema`.
    fn dataschema(self) -> &'static str;
    /// The default `dataclassification`.
    fn classification(self) -> Classification;
    /// The `datacategory`, when the event carries personal data.
    fn personal_data(self) -> Option<PersonalData>;
}

impl Catalogued for EventType {
    fn name(self) -> &'static str {
        self.as_str()
    }
    fn dataschema(self) -> &'static str {
        EventType::dataschema(self)
    }
    fn classification(self) -> Classification {
        EventType::classification(self)
    }
    fn personal_data(self) -> Option<PersonalData> {
        EventType::personal_data(self)
    }
}

/// An imsys type whose `data` follows a contract this catalogue does not own,
/// such as a role contract shared with other platforms. The service that sends
/// it declares it, with that contract's identifier as `dataschema`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleEvent {
    name: &'static str,
    dataschema: &'static str,
    classification: Classification,
    personal: Option<PersonalData>,
}

impl RoleEvent {
    /// A type named `name` whose `data` follows `dataschema`.
    ///
    /// # Panics
    /// If `name` is outside `de.imsys.`; at compile time in a `const`.
    #[must_use]
    pub const fn new(
        name: &'static str,
        dataschema: &'static str,
        classification: Classification,
        personal: Option<PersonalData>,
    ) -> Self {
        assert!(in_namespace(name), "an imsys type starts with `de.imsys.`");
        Self {
            name,
            dataschema,
            classification,
            personal,
        }
    }
}

const fn in_namespace(name: &str) -> bool {
    let (name, prefix) = (name.as_bytes(), PREFIX.as_bytes());
    if name.len() <= prefix.len() {
        return false;
    }
    let mut i = 0;
    while i < prefix.len() {
        if name[i] != prefix[i] {
            return false;
        }
        i += 1;
    }
    true
}

impl Catalogued for RoleEvent {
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

/// How the actor authenticated, the CloudEvents `authtype`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthType {
    /// A person: an employee at the desk or its command line.
    User,
    /// Another service, such as a platform whose event caused this one.
    ServiceAccount,
    /// The desk itself, with no person or service behind it.
    System,
}

impl AuthType {
    /// The wire value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::ServiceAccount => "service_account",
            Self::System => "system",
        }
    }
}

/// Who caused the event (CE-10): `authtype` and `authid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Actor<'a> {
    /// How they authenticated.
    pub authtype: AuthType,
    /// Their identifier: an employee ID or a service's name, never a secret.
    pub authid: &'a str,
}

impl<'a> Actor<'a> {
    /// A person, by employee ID.
    #[must_use]
    pub const fn user(authid: &'a str) -> Self {
        Self {
            authtype: AuthType::User,
            authid,
        }
    }

    /// Another service, by its configured name.
    #[must_use]
    pub const fn service(authid: &'a str) -> Self {
        Self {
            authtype: AuthType::ServiceAccount,
            authid,
        }
    }
}

/// The event that caused this one (CE-7, CE-8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cause<'a> {
    /// The direct cause's `id`.
    pub causationid: &'a str,
    /// The whole chain's id.
    pub correlationid: &'a str,
    /// The trace that started the chain, unchanged.
    pub traceparent: Option<&'a str>,
}

/// The attributes of one event beside its type and data.
#[derive(Clone, Copy, Debug)]
pub struct Envelope<'a> {
    /// Unique within `source` (CE-1), at most 256 characters.
    pub id: &'a str,
    /// The deployment, a URI with the tenant.
    pub source: &'a str,
    /// RFC 3339 with `Z` (CE-12).
    pub time: &'a str,
    /// The aggregate the event is about (CE-5).
    pub partitionkey: &'a str,
    /// Who caused it (CE-10).
    pub actor: Actor<'a>,
    /// The business reference (CE-4).
    pub subject: Option<&'a str>,
    /// The causing event, if any (CE-7).
    pub cause: Option<Cause<'a>>,
    /// A classification above the type's default for this one event; `None`
    /// keeps the default.
    pub classification: Option<Classification>,
}

fn lowered() -> Refusal {
    Refusal::Invalid {
        attribute: "dataclassification".into(),
        reason: "MUST NOT be below the type's default [CE-6]",
    }
}

fn unknown(attribute: &str, value: &str) -> Refusal {
    Refusal::Unknown {
        attribute: attribute.into(),
        value: value.into(),
    }
}

/// Build the event of `kind` with `data`.
///
/// # Errors
/// A [`Refusal`] for an attribute value CloudEvents does not allow, a
/// classification below the type's default, or `data` that is not JSON.
pub fn build(
    kind: impl Catalogued,
    envelope: &Envelope<'_>,
    data: &impl Serialize,
) -> Result<Event, Refusal> {
    let level = envelope.classification.unwrap_or(kind.classification());
    if level < kind.classification() {
        return Err(lowered());
    }
    let mut builder = Event::builder(envelope.id, envelope.source, kind.name())
        .dataschema(kind.dataschema())
        .datacontenttype("application/json")
        .time(envelope.time)
        .partitionkey(envelope.partitionkey)
        .dataclassification(level.as_str())
        .authtype(envelope.actor.authtype.as_str())
        .authid(envelope.actor.authid)
        .data(Data::json(data)?);
    if let Some(category) = kind.personal_data() {
        builder = builder
            .dataregulation(&[GDPR])
            .datacategory(category.as_str());
    }
    if let Some(subject) = envelope.subject {
        builder = builder.subject(subject);
    }
    if let Some(cause) = envelope.cause {
        builder = builder
            .causationid(cause.causationid)
            .correlationid(cause.correlationid);
        if let Some(trace) = cause.traceparent {
            builder = builder.traceparent(trace);
        }
    }
    builder.build()
}

/// The JSON event format, the bytes that travel and are signed.
#[must_use]
pub fn to_vec(event: &Event) -> Vec<u8> {
    cloudevents_kit::json::to_vec(event)
}

/// Open one event in the JSON format as `kind`.
///
/// # Errors
/// A [`Refusal`] when the bytes are no valid CloudEvent, or the event is of
/// another type or `dataschema`, lacks `time` or `partitionkey`, or is
/// classified below `kind`'s default or with an unknown level.
pub fn open_as(kind: impl Catalogued, bytes: &[u8]) -> Result<Event, Refusal> {
    let event = cloudevents_kit::json::from_slice(bytes)?;
    if event.ty() != kind.name() {
        return Err(unknown("type", event.ty()));
    }
    match event.dataschema() {
        Some(schema) if schema == kind.dataschema() => {}
        Some(schema) => return Err(unknown("dataschema", schema)),
        None => {
            return Err(Refusal::Missing {
                attribute: "dataschema".into(),
            });
        }
    }
    if event.time().is_none() {
        return Err(Refusal::Missing {
            attribute: "time".into(),
        });
    }
    if event.partitionkey().is_none() {
        return Err(Refusal::Missing {
            attribute: "partitionkey".into(),
        });
    }
    let classification = event.classification()?.ok_or_else(|| Refusal::Missing {
        attribute: "dataclassification".into(),
    })?;
    let level: Classification = classification
        .level
        .parse()
        .map_err(|_| unknown("dataclassification", classification.level))?;
    if level < kind.classification() {
        return Err(lowered());
    }
    if let Some(category) = kind.personal_data() {
        if !classification.regulations().any(|r| r == GDPR) {
            return Err(Refusal::Missing {
                attribute: Box::from("dataregulation"),
            });
        }
        if classification.category != Some(category.as_str()) {
            return Err(unknown(
                "datacategory",
                classification.category.unwrap_or_default(),
            ));
        }
    }
    Ok(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DELIVERY_ACCEPTED, DELIVERY_FAILED};
    use alloc::string::String;
    use serde_json::{Value, json};

    const ERASED: RoleEvent = RoleEvent::new(
        "de.imsys.metering-point.erased",
        "urn:example:erasure:1",
        Classification::Confidential,
        Some(PersonalData::Standard),
    );

    fn envelope(classification: Option<Classification>) -> Envelope<'static> {
        Envelope {
            id: "read-42-completed",
            source: "https://gwa.example/tenants/lab/imsys",
            time: "2026-11-30T09:46:00Z",
            partitionkey: "DE0001",
            actor: Actor::user("e-1042"),
            subject: Some("order-7"),
            cause: Some(Cause {
                causationid: "in-1",
                correlationid: "chain-1",
                traceparent: None,
            }),
            classification,
        }
    }

    fn json_of(event: &Event) -> Value {
        serde_json::from_slice(&to_vec(event)).unwrap()
    }

    #[test]
    fn build_sets_every_required_attribute_from_the_type_and_the_arguments() {
        let event = build(DELIVERY_ACCEPTED, &envelope(None), &json!({"job": 42})).unwrap();
        let v = json_of(&event);
        assert_eq!(v["type"], DELIVERY_ACCEPTED.as_str());
        assert_eq!(v["dataschema"], DELIVERY_ACCEPTED.dataschema());
        assert_eq!(v["partitionkey"], "DE0001");
        assert_eq!(v["dataclassification"], "confidential");
        assert_eq!(v["dataregulation"], "GDPR");
        assert_eq!(v["datacategory"], "standard");
        assert_eq!(v["authtype"], "user");
        assert_eq!(v["authid"], "e-1042");
        assert_eq!(v["causationid"], "in-1");
        assert_eq!(v["correlationid"], "chain-1");
        assert_eq!(v["subject"], "order-7");
        assert_eq!(v["data"]["job"], 42);
        let role = build(
            ERASED,
            &envelope(Some(Classification::Restricted)),
            &json!({}),
        )
        .unwrap();
        assert_eq!(json_of(&role)["dataclassification"], "restricted");
    }

    #[test]
    fn classification_may_be_raised_never_lowered() {
        assert_eq!(
            build(
                DELIVERY_ACCEPTED,
                &envelope(Some(Classification::Internal)),
                &json!({})
            )
            .unwrap_err()
            .attribute(),
            Some("dataclassification")
        );
    }

    #[test]
    fn open_as_refuses_what_a_receiver_must_not_accept() {
        let good = json_of(&build(DELIVERY_ACCEPTED, &envelope(None), &json!({})).unwrap());
        let open = |v: &Value| open_as(DELIVERY_ACCEPTED, &serde_json::to_vec(v).unwrap());
        assert!(open(&good).is_ok());
        let refused = |change: &dyn Fn(&mut Value)| {
            let mut v = good.clone();
            change(&mut v);
            open(&v).unwrap_err()
        };
        assert_eq!(
            refused(&|v| v["dataclassification"] = json!("internal")).attribute(),
            Some("dataclassification")
        );
        assert_eq!(
            refused(&|v| v["dataclassification"] = json!("secret")).code(),
            "unknown-value"
        );
        for missing in [
            "time",
            "partitionkey",
            "dataclassification",
            "dataschema",
            "dataregulation",
        ] {
            let refusal = refused(&|v| {
                v.as_object_mut().unwrap().remove(missing);
            });
            assert!(refusal.attribute().is_some(), "{missing}: {refusal}");
        }
        assert_eq!(
            refused(&|v| v["dataschema"] = json!("https://elsewhere.example/x.json")).attribute(),
            Some("dataschema")
        );
        assert_eq!(
            open_as(DELIVERY_FAILED, &serde_json::to_vec(&good).unwrap())
                .unwrap_err()
                .attribute(),
            Some("type")
        );
        let _: String = good["id"].as_str().unwrap().into();
    }

    #[test]
    #[should_panic(expected = "de.imsys.")]
    fn role_events_stay_in_the_namespace() {
        let _ = RoleEvent::new("de.other.x", "urn:x", Classification::Public, None);
    }
}
