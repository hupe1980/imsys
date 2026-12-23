//! The CloudEvents the imsys gateway administration desk sends, and nothing
//! else.
//!
//! Every [`EventType`] names a type the desk actually puts on the wire, with
//!
//! - its wire name, `de.imsys.<aggregate>.<event>` in the past tense,
//! - the versioned, closed JSON Schema its `data` follows
//!   ([`EventType::dataschema`]),
//! - its default `dataclassification` ([`EventType::classification`]),
//! - its GDPR category, when it is about a household ([`EventType::personal_data`]).
//!
//! The desk's sending path takes all three from here, so no handler decides
//! them. Receivers route by `dataschema`, never by `type`.
//!
//! With default features the crate has no dependencies, no `std` and no
//! allocator, and does no I/O. Features add, in layers:
//!
//! - `serde`: typed `data` for each type ([`payload`]);
//! - `envelope`: build and open whole events on `cloudevents-kit`
//!   ([`envelope`]), with the partition key, the classification and the actor
//!   as required arguments;
//! - `schema`: each type's published JSON Schema ([`EventType::schema`]).
//!
//! ```
//! use gwa_events::{Classification, DELIVERY_ACCEPTED, EventType, PersonalData};
//!
//! let kind: EventType = "de.imsys.gateway.delivery.accepted".parse().unwrap();
//! assert_eq!(kind, DELIVERY_ACCEPTED);
//! assert_eq!(gwa_events::find("de.imsys.gateway.delivery.accepted"), Some(kind));
//! assert_eq!(kind.classification(), Classification::Confidential);
//! assert_eq!(kind.personal_data(), Some(PersonalData::Standard));
//! assert_eq!(
//!     kind.dataschema(),
//!     "https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.delivery.accepted.json"
//! );
//! assert!("de.imsys.gateway.delivery.invented".parse::<EventType>().is_err());
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

#[cfg(feature = "serde")]
extern crate alloc;

#[cfg(feature = "envelope")]
pub mod envelope;
#[cfg(feature = "serde")]
pub mod payload;

use core::fmt;
use core::str::FromStr;

/// The prefix of every imsys event type.
pub const PREFIX: &str = "de.imsys.";

/// The `dataregulation` value of every event that carries personal data.
pub const GDPR: &str = "GDPR";

/// Where the schemas are published. Each schema's path carries its major version.
pub const SCHEMA_BASE: &str = "https://hupe1980.github.io/imsys/contracts/events/v1/";

/// A catalogued event type. Only this crate can make one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct EventType {
    name: &'static str,
    dataschema: &'static str,
    classification: Classification,
    personal: Option<PersonalData>,
}

impl EventType {
    /// The CloudEvents `type`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        self.name
    }

    /// The CloudEvents `dataschema`. Receivers match it exactly.
    #[must_use]
    pub const fn dataschema(self) -> &'static str {
        self.dataschema
    }

    /// The default `dataclassification`. An emitter may raise it for one event,
    /// never lower it.
    #[must_use]
    pub const fn classification(self) -> Classification {
        self.classification
    }

    /// The `datacategory` when the event carries personal data; `dataregulation`
    /// is then [`GDPR`].
    #[must_use]
    pub const fn personal_data(self) -> Option<PersonalData> {
        self.personal
    }
}

#[cfg(feature = "schema")]
impl EventType {
    /// The published JSON Schema of this type's `data`, byte for byte the
    /// document at [`EventType::dataschema`].
    #[must_use]
    pub fn schema(self) -> &'static str {
        match self.name {
            "de.imsys.gateway.delivery.accepted" => {
                include_str!("../schemas/de.imsys.gateway.delivery.accepted.json")
            }
            "de.imsys.gateway.delivery.failed" => {
                include_str!("../schemas/de.imsys.gateway.delivery.failed.json")
            }
            "de.imsys.gateway.delivery.superseded" => {
                include_str!("../schemas/de.imsys.gateway.delivery.superseded.json")
            }
            "de.imsys.gateway.alarm.raised" => {
                include_str!("../schemas/de.imsys.gateway.alarm.raised.json")
            }
            "de.imsys.gateway.control-path.tested" => {
                include_str!("../schemas/de.imsys.gateway.control-path.tested.json")
            }
            "de.imsys.gateway.limit.confirmed" => {
                include_str!("../schemas/de.imsys.gateway.limit.confirmed.json")
            }
            "de.imsys.gateway.limit.ended" => {
                include_str!("../schemas/de.imsys.gateway.limit.ended.json")
            }
            "de.imsys.gateway.limit.failed" => {
                include_str!("../schemas/de.imsys.gateway.limit.failed.json")
            }
            "de.imsys.gateway.state.changed" => {
                include_str!("../schemas/de.imsys.gateway.state.changed.json")
            }
            _ => unreachable!("every catalogued type has a published schema"),
        }
    }
}

/// The catalogued type named `name`, if imsys sends it.
#[must_use]
pub fn find(name: &str) -> Option<EventType> {
    ALL.iter().copied().find(|t| t.name == name)
}

/// Every catalogued type, in wire-name order.
#[must_use]
pub const fn all() -> &'static [EventType] {
    ALL
}

impl fmt::Display for EventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name)
    }
}

impl AsRef<str> for EventType {
    fn as_ref(&self) -> &str {
        self.name
    }
}

/// A string that names no catalogued event type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UnknownEventType;

impl fmt::Display for UnknownEventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not an event type imsys sends")
    }
}

impl core::error::Error for UnknownEventType {}

impl FromStr for EventType {
    type Err = UnknownEventType;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        find(s).ok_or(UnknownEventType)
    }
}

/// A value an extension attribute does not define.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct UnknownValue;

impl fmt::Display for UnknownValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a value the extension defines")
    }
}

impl core::error::Error for UnknownValue {}

/// The four levels of the CloudEvents `dataclassification` extension, ordered
/// from least to most sensitive.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Classification {
    /// Anyone may read it.
    Public,
    /// The operator's own business, no household in it.
    Internal,
    /// About one household, its meter or its gateway.
    Confidential,
    /// Would cause serious harm if disclosed.
    Restricted,
}

impl Classification {
    /// The wire value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Internal => "internal",
            Self::Confidential => "confidential",
            Self::Restricted => "restricted",
        }
    }
}

impl fmt::Display for Classification {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Classification {
    type Err = UnknownValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "public" => Ok(Self::Public),
            "internal" => Ok(Self::Internal),
            "confidential" => Ok(Self::Confidential),
            "restricted" => Ok(Self::Restricted),
            _ => Err(UnknownValue),
        }
    }
}

/// The `datacategory` of personal data under the GDPR.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum PersonalData {
    /// Ordinary personal data: what a household consumed and when.
    Standard,
    /// Data whose disclosure needs extra care.
    Sensitive,
    /// Art. 9 GDPR special categories.
    SpecialCategory,
}

impl PersonalData {
    /// The wire value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Sensitive => "sensitive",
            Self::SpecialCategory => "special-category",
        }
    }
}

impl fmt::Display for PersonalData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PersonalData {
    type Err = UnknownValue;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "standard" => Ok(Self::Standard),
            "sensitive" => Ok(Self::Sensitive),
            "special-category" => Ok(Self::SpecialCategory),
            _ => Err(UnknownValue),
        }
    }
}

macro_rules! catalogue {
    ($( $(#[$doc:meta])* $id:ident = $name:literal; )*) => {
        $(
            $(#[$doc])*
            pub const $id: EventType = EventType {
                name: $name,
                dataschema: concat!(
                    "https://hupe1980.github.io/imsys/contracts/events/v1/", $name, ".json"
                ),
                classification: Classification::Confidential,
                personal: Some(PersonalData::Standard),
            };
        )*

        /// Every catalogued type, in wire-name order.
        pub const ALL: &[EventType] = &[$($id),*];
    };
}

catalogue! {
    /// A gateway reported an invalid clock, or logged an event the operator
    /// watches.
    ALARM_RAISED = "de.imsys.gateway.alarm.raised";
    /// An order tested a site's control path, with its result and date.
    CONTROL_PATH_TESTED = "de.imsys.gateway.control-path.tested";
    /// A gateway accepted a delivery order and sends the readings, signed and
    /// encrypted, to the EMT named in its processing profile.
    DELIVERY_ACCEPTED = "de.imsys.gateway.delivery.accepted";
    /// A gateway refused a delivery order, for example because it could not
    /// read its meter. Nothing was delivered.
    DELIVERY_FAILED = "de.imsys.gateway.delivery.failed";
    /// An operator replaced a pending order with a successor after the
    /// gateway's target changed. The successor's outcome follows as its own event.
    DELIVERY_SUPERSEDED = "de.imsys.gateway.delivery.superseded";
    /// The device behind a gateway confirmed a power limit.
    LIMIT_CONFIRMED = "de.imsys.gateway.limit.confirmed";
    /// A confirmed limit ran out, or another order replaced or lifted it.
    LIMIT_ENDED = "de.imsys.gateway.limit.ended";
    /// A power limit was refused, unanswered or never delivered.
    LIMIT_FAILED = "de.imsys.gateway.limit.failed";
    /// Everything the desk holds about a gateway, after a state read or an
    /// inventory change. The latest event per gateway replaces all earlier ones.
    STATE_CHANGED = "de.imsys.gateway.state.changed";
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::format;

    #[test]
    fn every_type_is_namespaced_versioned_and_household_data() {
        let mut previous = "";
        for kind in ALL {
            assert!(kind.as_str().starts_with(PREFIX));
            assert!(kind.as_str() > previous, "ALL is sorted and unique");
            previous = kind.as_str();
            let schema = kind.dataschema();
            assert!(schema.starts_with(SCHEMA_BASE));
            assert_eq!(&schema[SCHEMA_BASE.len()..schema.len() - 5], kind.as_str());
            assert_eq!(kind.classification(), Classification::Confidential);
            assert_eq!(kind.personal_data(), Some(PersonalData::Standard));
            assert_eq!(kind.as_str().parse(), Ok(*kind));
        }
    }

    #[cfg(feature = "schema")]
    #[test]
    fn each_embedded_schema_is_the_one_its_dataschema_names() {
        for kind in all() {
            let id = format!("\"$id\": \"{}\"", kind.dataschema());
            assert!(kind.schema().contains(&id), "{kind}");
        }
    }

    #[test]
    fn extension_values_round_trip_and_unknown_values_are_refused() {
        for c in [
            Classification::Public,
            Classification::Internal,
            Classification::Confidential,
            Classification::Restricted,
        ] {
            assert_eq!(c.as_str().parse(), Ok(c));
        }
        for p in [
            PersonalData::Standard,
            PersonalData::Sensitive,
            PersonalData::SpecialCategory,
        ] {
            assert_eq!(p.as_str().parse(), Ok(p));
        }
        assert_eq!("secret".parse::<Classification>(), Err(UnknownValue));
        assert_eq!("Confidential".parse::<Classification>(), Err(UnknownValue));
        assert_eq!("".parse::<PersonalData>(), Err(UnknownValue));
        assert!(Classification::Internal < Classification::Confidential);
    }
}
