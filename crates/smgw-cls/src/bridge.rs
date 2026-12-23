//! Map commissioned IEC 61850 controls to EEBUS consumption (LPC) and production (LPP) limits.
//!
//! Configure the two control references, the reference power in watts, and the
//! target device. The limit control accepts a floating-point percentage (0–100).
//! A separate boolean control releases the limit. The caller authenticates and
//! authorizes operate events, drives SPINE delivery, and observes acknowledgement.
//! For commissioned legacy relay controls and contact feedback, see [`relay`].
//! Use [`measurement::PowerReadback`] to expose independently measured power over MMS.

pub mod measurement;
pub mod relay;

use core::{fmt, num::NonZeroU32, time::Duration};
pub use eebus::usecases::limitation::Direction;
use eebus::{
    model::AddressDevice,
    usecases::limitation::{EnergyGuardActor, LimitWrite},
};
use iec61850_kit::{
    Fc, ObjectReference,
    common::ControlModel,
    proto::data::Value,
    server::{ControlEvent, Stage},
};

/// Map one pair of commissioned MMS controls to a consumption or production Energy Guard.
pub struct PowerLimitBridge {
    direction: Direction,
    percent_control: String,
    release_control: String,
    device: AddressDevice,
    rated_watts: NonZeroU32,
}

/// Why the bridge refused a command before dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeError {
    InvalidMapping,
    Expired,
    UnmappedControl,
    UnsupportedOperation,
    InvalidValue,
    PeerUnavailable,
}

impl fmt::Display for BridgeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidMapping => "invalid commissioned bridge mapping",
            Self::Expired => "the command admission deadline has passed",
            Self::UnmappedControl => "no configured mapping for this control",
            Self::UnsupportedOperation => "expected an immediate, non-test operate",
            Self::InvalidValue => "invalid control value for this mapping",
            Self::PeerUnavailable => {
                "the guard direction or ready peer does not match this mapping"
            }
        })
    }
}

impl std::error::Error for BridgeError {}

/// Local scheduling receipt. The enclosing MMS association supplies correlation
/// context for the control number. Confirm delivery from EEBUS guard events.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScheduledLimit {
    /// The originating MMS control number.
    pub control_number: u8,
    /// Power magnitude in watts for either direction. `Some(0.0)` is active and `None` releases.
    pub watts: Option<f64>,
}

// The bridge compares the configured names directly with MMS wire names.
fn validate_reference(name: &str, fc: Fc, min_depth: usize) -> Result<(), BridgeError> {
    let reference = ObjectReference::parse(name).map_err(|_| BridgeError::InvalidMapping)?;
    if reference.fc != Some(fc)
        || reference.path().count() < min_depth
        || name.contains(['.', '(', ')'])
    {
        return Err(BridgeError::InvalidMapping);
    }
    Ok(())
}

fn validate_controls(first: &str, second: &str) -> Result<(), BridgeError> {
    if first == second {
        return Err(BridgeError::InvalidMapping);
    }
    validate_reference(first, Fc::CO, 1)?;
    validate_reference(second, Fc::CO, 1)
}

fn admit_operate(
    event: &ControlEvent,
    expires_at: Duration,
    now: Duration,
) -> Result<(), BridgeError> {
    if now >= expires_at {
        return Err(BridgeError::Expired);
    }
    if event.stage != Stage::Operate
        || event.model == ControlModel::StatusOnly
        || event.request.test
        || event.request.oper_tm.is_some()
    {
        return Err(BridgeError::UnsupportedOperation);
    }
    Ok(())
}

fn percentage(input: &Value) -> Result<f64, BridgeError> {
    // An APC Oper carries ctlVal as an AnalogueValue structure.
    let value = match input {
        Value::Structure(fields) => match fields.as_slice() {
            [value] => value,
            _ => return Err(BridgeError::InvalidValue),
        },
        scalar => scalar,
    };
    let percent = match value {
        Value::Float32(n) => f64::from(*n),
        Value::Float64(n) => *n,
        _ => return Err(BridgeError::InvalidValue),
    };
    if !(0.0..=100.0).contains(&percent) {
        return Err(BridgeError::InvalidValue);
    }
    Ok(percent)
}

impl PowerLimitBridge {
    /// Bind the limit and release controls to one device, power rating and direction.
    pub fn new(
        direction: Direction,
        percent_control: &str,
        release_control: &str,
        device: AddressDevice,
        rated_watts: NonZeroU32,
    ) -> Result<Self, BridgeError> {
        validate_controls(percent_control, release_control)?;
        if device.as_str().trim().is_empty() {
            return Err(BridgeError::InvalidMapping);
        }
        Ok(Self {
            direction,
            percent_control: percent_control.into(),
            release_control: release_control.into(),
            device,
            rated_watts,
        })
    }

    fn command(
        &self,
        event: &ControlEvent,
        expires_at: Duration,
        now: Duration,
    ) -> Result<Option<f64>, BridgeError> {
        admit_operate(event, expires_at, now)?;
        if event.object == self.percent_control {
            let percent = percentage(&event.request.ctl_val)?;
            Ok(Some(f64::from(self.rated_watts.get()) * percent / 100.0))
        } else if event.object == self.release_control {
            if event.request.ctl_val != Value::Boolean(true) {
                return Err(BridgeError::InvalidValue);
            }
            Ok(None)
        } else {
            Err(BridgeError::UnmappedControl)
        }
    }

    /// Schedule an authorized event before its monotonic admission deadline.
    /// Delivery, acknowledgement and physical enforcement are later outcomes.
    pub fn schedule(
        &self,
        guard: &mut EnergyGuardActor,
        event: &ControlEvent,
        expires_at: Duration,
        now: Duration,
    ) -> Result<ScheduledLimit, BridgeError> {
        let limit = self
            .command(event, expires_at, now)?
            .map(LimitWrite::active);
        if !guard.serves(self.direction) || !guard.is_ready(&self.device, self.direction) {
            return Err(BridgeError::PeerUnavailable);
        }
        guard
            .require(&self.device, self.direction, limit)
            .map_err(|_| BridgeError::InvalidValue)?;
        Ok(ScheduledLimit {
            control_number: event.request.ctl_num,
            watts: limit.map(|limit| limit.watts()),
        })
    }
}
