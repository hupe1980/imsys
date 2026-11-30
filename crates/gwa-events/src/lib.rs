//! The CloudEvents types the imsys gateway administration desk sends, and
//! nothing else.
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
//! The crate has no dependencies and no `std`, and does no I/O.
//!
//! ```
//! use gwa_events::{Classification, EventType, PersonalData, READ_COMPLETED};
//!
//! let kind: EventType = "de.imsys.gateway.read.completed".parse().unwrap();
//! assert_eq!(kind, READ_COMPLETED);
//! assert_eq!(kind.classification(), Classification::Confidential);
//! assert_eq!(kind.personal_data(), Some(PersonalData::Standard));
//! assert_eq!(
//!     kind.dataschema(),
//!     "https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.read.completed.json"
//! );
//! assert!("de.imsys.gateway.read.invented".parse::<EventType>().is_err());
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]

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
        ALL.iter()
            .copied()
            .find(|t| t.name == s)
            .ok_or(UnknownEventType)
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
    /// A gateway read reached the meter and its readings are committed.
    READ_COMPLETED = "de.imsys.gateway.read.completed";
    /// A gateway read ended without readings, for example because the gateway
    /// could not reach its meter.
    READ_FAILED = "de.imsys.gateway.read.failed";
    /// An operator replaced a pending read with a successor after the gateway's
    /// target changed. The successor's outcome follows as its own event.
    READ_SUPERSEDED = "de.imsys.gateway.read.superseded";
}

#[cfg(test)]
mod tests {
    use super::*;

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
