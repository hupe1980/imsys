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

/// `de.imsys.gateway.state.changed`: the gateway's full state. The latest event
/// per gateway replaces all earlier ones.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateChanged {
    /// The gateway's wake-up recipient, 18 lowercase hex digits.
    pub gateway: String,
    /// Its DIN 43863-5 identification, such as `ETST0000000001`.
    pub identification: String,
    /// The inventory revision in force.
    pub revision: i64,
    /// `false` once the gateway is retired.
    pub active: bool,
    /// The TR-03109-1 edition it is certified for, such as `2.0`. The WAN-API needs 2.0.
    pub tr_edition: String,
    /// When its TLS certificate expires, RFC 3339 in UTC. The gateway cannot connect afterwards.
    pub certificate_expires: String,
    /// When it last answered an order, RFC 3339 in UTC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_contact: Option<String>,
    /// What it last reported about itself; absent before the first state read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<GatewayState>,
}

/// What a gateway reported about itself in one read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayState {
    /// When the desk read it, RFC 3339 in UTC.
    pub read_at: String,
    /// The manufacturer.
    pub manufacturer: String,
    /// The firmware version.
    pub firmware: String,
    /// The gateway's view of its clock.
    pub clock: Clock,
    /// What its security module holds.
    pub security_module: SecurityModule,
    /// The firmware update process, such as `idle`.
    pub firmware_update: String,
    /// The meters it sees; absent once the household was erased.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meters: Option<alloc::vec::Vec<Meter>>,
}

/// A gateway's view of its clock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Clock {
    /// The gateway considers its time valid.
    pub synchronized: bool,
    /// Its time when it answered.
    pub current_time: String,
    /// Its last successful synchronization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_sync: Option<String>,
}

/// Key references in a gateway's security module; never key material.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecurityModule {
    /// Root certificates.
    pub root_certificates: alloc::vec::Vec<u32>,
    /// The administrator's keys.
    pub administrator_keys: alloc::vec::Vec<u32>,
    /// External authentication is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_authentication: Option<bool>,
}

/// A meter a gateway sees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meter {
    /// FLAG and eight-digit serial, such as `EMH12345678`.
    pub identification: String,
    /// When the gateway last received it.
    pub last_seen: String,
}

/// What raised an alarm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlarmSource {
    /// The gateway reported its time as invalid.
    Clock,
    /// A watched event in the system log.
    SystemLog,
    /// A watched event in the calibration log.
    CalibrationLog,
}

/// `de.imsys.gateway.alarm.raised`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlarmRaised {
    /// The desk's alarm ID.
    pub alarm: i64,
    /// The gateway's wake-up recipient, 18 lowercase hex digits.
    pub gateway: String,
    /// Its DIN 43863-5 identification.
    pub identification: String,
    /// What raised it.
    pub source: AlarmSource,
    /// When: the log entry's time, or when the clock was read.
    pub occurred_at: String,
    /// The log entry's code as `VENDOR.EVENT.SUB`; absent for the clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The log entry's number; absent for the clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<i64>,
}
