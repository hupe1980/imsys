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
    /// Its TR-03109-1 certificate at the BSI, such as `BSI-K-TR-1234-2026`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tr_certificate: Option<String>,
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

/// How a site is controlled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlPath {
    /// Through a control box.
    Box,
    /// By the gateway itself.
    Direct,
}

/// Which way the limited power flows, seen from the household.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Drawn from the grid (§ 14a EnWG).
    Consumption,
    /// Fed into the grid (§ 9 EEG).
    Production,
}

/// What every limit event names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitOrder {
    /// The desk's order ID.
    pub order: i64,
    /// The gateway's wake-up recipient, 18 lowercase hex digits.
    pub gateway: String,
    /// How the site is controlled.
    pub control_path: ControlPath,
    /// The direction the limit holds for.
    pub direction: Direction,
    /// The most power ordered; absent when the order lifts the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_power_watts: Option<u32>,
    /// How long it was ordered to hold; absent when the order lifts the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_seconds: Option<u32>,
    /// The order is a test of the control path.
    pub test: bool,
    /// The submitter's reference, mirrored in `subject`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_reference: Option<String>,
    /// The metering point bound when the order was placed.
    pub metering_point: String,
}

/// The entries of the gateway's system log that prove what happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// `BSI.12020.0`: the gateway sent the limit.
    pub sent_sequence: i64,
    /// `BSI.12021.0` or `BSI.12021.1`: the device confirmed or refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_sequence: Option<i64>,
}

/// `de.imsys.gateway.limit.confirmed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitConfirmed {
    /// The order.
    #[serde(flatten)]
    pub order: LimitOrder,
    /// When the gateway sent it, RFC 3339 in UTC.
    pub sent_at: String,
    /// When the device confirmed it. The limit holds from then on.
    pub confirmed_at: String,
    /// When it ends unless another order replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<String>,
    /// The log entries.
    pub evidence: Evidence,
}

/// Why a limit was not confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LimitFailure {
    /// The gateway took no order.
    GatewayRefused,
    /// The device refused.
    DeviceRefused,
    /// The device did not answer. It may still apply the limit.
    Unanswered,
    /// The dispatch stopped without an answer from the gateway. Whether the
    /// limit applies is unknown.
    Undelivered,
}

/// `de.imsys.gateway.limit.failed`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitFailed {
    /// The order.
    #[serde(flatten)]
    pub order: LimitOrder,
    /// Why.
    pub reason: LimitFailure,
    /// The gateway's `cor:error` when it took no order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
    /// When the desk learned it.
    pub failed_at: String,
    /// When the gateway sent the limit; absent when it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<String>,
    /// The log entries, when the gateway sent the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
}

/// Why a limit is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndReason {
    /// Its duration is over.
    Expired,
    /// Another limit in the same direction took its place.
    Replaced,
    /// An order without a power lifted it.
    Lifted,
}

/// How the desk knows that a limit is over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndBasis {
    /// Computed from confirmation and duration; gateways log no end.
    Scheduled,
    /// The device confirmed the later order.
    Observed,
}

/// `de.imsys.gateway.limit.ended`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LimitEnded {
    /// The order whose limit is over.
    #[serde(flatten)]
    pub order: LimitOrder,
    /// Why.
    pub reason: EndReason,
    /// How the desk knows.
    pub basis: EndBasis,
    /// When, RFC 3339 in UTC.
    pub ended_at: String,
}

/// The result of a control-path test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestResult {
    /// The device confirmed the test limit.
    Passed,
    /// It did not.
    Failed,
}

/// `de.imsys.gateway.control-path.tested`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlPathTested {
    /// The desk's order ID.
    pub order: i64,
    /// The gateway's wake-up recipient, 18 lowercase hex digits.
    pub gateway: String,
    /// The path tested.
    pub control_path: ControlPath,
    /// The direction tested.
    pub direction: Direction,
    /// The submitter's reference, mirrored in `subject`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_reference: Option<String>,
    /// The metering point bound when the order was placed.
    pub metering_point: String,
    /// Whether the path works.
    pub result: TestResult,
    /// Why it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<LimitFailure>,
    /// When the device answered, or when the desk learned that it had not.
    pub tested_at: String,
    /// The German calendar day of `tested_at`, `YYYY-MM-DD`.
    pub tested_on: String,
    /// The log entries, when the gateway sent the limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
}
