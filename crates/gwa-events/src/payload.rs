//! The `data` of each catalogued type, as the published schemas define it.
//!
//! No type carries a reading: the gateway delivers values to its EMT, never to
//! the administrator (TR-03109-1 v2.0 §2.2.3). Unknown fields are ignored
//! rather than refused, so a minor addition to a schema does not break a
//! receiver.
//!
//! ```
//! use gwa_events::payload::{DeliveryFailed, FailureReason, Kind};
//!
//! let data: DeliveryFailed = serde_json::from_str(r#"{
//!     "order": 43, "gateway": "0e5453540000000001", "kind": "historic",
//!     "window": {"start": "2026-11-30T09:00:00Z", "end": "2026-11-30T09:45:00Z", "period_seconds": 900},
//!     "reason": "meter-unavailable", "refusal": "TST.1.0"
//! }"#).unwrap();
//! assert_eq!(data.order.kind, Kind::Historic);
//! assert_eq!(data.reason, FailureReason::MeterUnavailable);
//! ```
use alloc::string::String;
use serde::{Deserialize, Serialize};

/// The three quarter-hour slots an order names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Window {
    /// First slot, inclusive, RFC 3339 in UTC.
    pub start: String,
    /// End of the last slot, exclusive.
    pub end: String,
    /// Always 900.
    pub period_seconds: u32,
}

/// What the gateway delivers to its EMT.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The window, exported from the processing profile's history.
    Historic,
    /// The current reading; the window's day is the meter reading date.
    OnDemand,
}

/// What every delivery event names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    /// The desk's order ID.
    pub order: i64,
    /// The gateway's wake-up recipient, 18 lowercase hex digits.
    pub gateway: String,
    /// What the gateway was asked to deliver.
    pub kind: Kind,
    /// The slots the order names.
    pub window: Window,
    /// The submitter's reference, mirrored in `subject`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_reference: Option<String>,
    /// The metering point bound when the order was submitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metering_point: Option<String>,
}

/// `de.imsys.gateway.delivery.accepted`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryAccepted {
    /// The order.
    #[serde(flatten)]
    pub order: Order,
}

/// Why a gateway refused an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureReason {
    /// The gateway could not read the meter behind the profile.
    MeterUnavailable,
    /// Any other refusal; `refusal` names it.
    Refused,
}

/// `de.imsys.gateway.delivery.failed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryFailed {
    /// The order.
    #[serde(flatten)]
    pub order: Order,
    /// Why.
    pub reason: FailureReason,
    /// The gateway's `cor:error` as `VENDOR.EVENT.SUB`.
    pub refusal: String,
}

/// `de.imsys.gateway.delivery.superseded`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliverySuperseded {
    /// The order.
    #[serde(flatten)]
    pub order: Order,
    /// The successor order's ID; its outcome follows as its own event.
    pub successor: i64,
    /// The operator's reason.
    pub reason: String,
}
