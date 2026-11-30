//! Import an authenticated wireless M-Bus (OMS) gas meter telegram into a TAF 15 history.
//!
//! Open the radio telegram with the [upstream crate](protocol), for example
//! [`protocol::wireless::open`] with the meter's key. Then pass its application layer
//! to [`capture_telegram`]. Only telegrams whose MAC or tag verified (OMS mode 7 with an
//! AFL CMAC, or mode 10) are accepted. Mode 5 and the ELL hide a reading, but anyone in
//! radio range can alter it without the key, so they are rejected as unauthenticated.
//!
//! Gas meters push readings without a gateway request. The host times them with its
//! own clock ([`Slot`]) and keeps the last accepted message counter. It stores
//! [`Accepted::counter`] in the same transaction as the history and passes it back as
//! `last_counter` on the next call. A counter that does not rise is a replay.

/// Upstream M-Bus and OMS types (`mbus-kit` with OMS security).
pub use mbus_kit as protocol;

use crate::Slot;
use core::fmt;
use protocol::{Address, Application, Function, Kind, Modifier, Unit, app::Authenticity};
use smgw_core::taf15;

/// The meter and register commissioned for one gas channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source<'a> {
    /// The volume register OBIS (for example `7-0:3.0.0*255`) with unit `m³`.
    pub channel: taf15::Channel<'a>,
    /// Manufacturer, identification number and medium from the meter's key sheet.
    /// The version field is ignored.
    pub meter: Address,
}

/// An accepted reading and the message counter the host must store with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accepted {
    pub capture: taf15::Capture,
    /// The authenticated OMS message counter of this telegram.
    pub counter: u32,
}

/// Why a telegram was not imported. The destination is unchanged in every case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// The meter address or destination channel differs from commissioning.
    WrongSource,
    /// The telegram is plaintext, still encrypted, or only encrypted without a MAC.
    Unauthenticated,
    /// The message counter is not greater than the last accepted counter.
    Replay,
    /// The authenticated plain volume register is missing or appears more than once.
    Register,
    /// The register is not in m³, or the channel unit is not `m³`.
    Unit,
    /// The register value is not an exact integer quantity.
    Value,
    /// The reception time lies outside the slot it should fill.
    Slot,
    /// A record of the telegram is malformed.
    Decode(protocol::Error),
    /// The destination rejected the slot or a conflicting reading.
    Capture(taf15::Error),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongSource => "meter address or channel differs from commissioning",
            Self::Unauthenticated => "telegram is not authenticated by an OMS MAC or tag",
            Self::Replay => "message counter did not increase",
            Self::Register => "expected exactly one authenticated plain volume register",
            Self::Unit => "expected a volume register in m³",
            Self::Value => "expected an exact integer register value",
            Self::Slot => "reception time is outside the slot",
            Self::Decode(e) => return write!(f, "M-Bus: {e}"),
            Self::Capture(e) => return e.fmt(f),
        })
    }
}

impl core::error::Error for ReadError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Decode(e) => Some(e),
            Self::Capture(e) => Some(e),
            _ => None,
        }
    }
}

fn same_meter(a: Address, b: Address) -> bool {
    a.manufacturer == b.manufacturer && a.id == b.id && a.medium == b.medium
}

/// Record the volume register of one authenticated telegram at `slot`.
///
/// The register is the single record with instantaneous function, storage 0,
/// tariff 0, subunit 0, kind volume, unit m³ and no modifier other than a scale. The
/// MAC or tag must cover the record's own bytes ([`protocol::Record::authenticity`]); a
/// record nothing protects is ignored.
pub fn capture_telegram<const N: usize>(
    app: &Application<'_>,
    source: &Source<'_>,
    slot: Slot,
    last_counter: Option<u32>,
    destination: &mut taf15::Profile<'_, N>,
) -> Result<Accepted, ReadError> {
    if destination.channel() != source.channel
        || !app
            .meter()
            .is_some_and(|meter| same_meter(meter, source.meter))
    {
        return Err(ReadError::WrongSource);
    }
    if source.channel.unit != "m³" {
        return Err(ReadError::Unit);
    }
    let Authenticity::Authenticated { counter } = app.authenticity else {
        return Err(ReadError::Unauthenticated);
    };
    if last_counter.is_some_and(|last| counter <= last) {
        return Err(ReadError::Replay);
    }
    if !slot.contains_reception(destination.period().seconds()) {
        return Err(ReadError::Slot);
    }

    let records = app.records().ok_or(ReadError::Unauthenticated)?;
    let mut found = None;
    for record in records {
        let record = record.map_err(ReadError::Decode)?;
        let dib = record.dib;
        let plain = dib.function == Function::Instantaneous
            && (dib.storage, dib.tariff, dib.subunit) == (0, 0, 0)
            && record.description().kind == Kind::Volume
            && record
                .vib
                .modifiers()
                .all(|m| matches!(m, Modifier::Scale(_)));
        let covered = matches!(record.authenticity, Authenticity::Authenticated { .. });
        if !plain || !covered {
            continue;
        }
        if found.is_some() {
            return Err(ReadError::Register);
        }
        found = Some(record);
    }
    let record = found.ok_or(ReadError::Register)?;
    let quantity = record.quantity().ok_or(ReadError::Value)?;
    if quantity.unit != Some(Unit::M3) {
        return Err(ReadError::Unit);
    }
    let capture = destination
        .capture(
            source.channel,
            taf15::Record {
                reference_utc: slot.reference_utc,
                measured_utc: slot.received_utc,
                coefficient: quantity.mantissa,
                scale: quantity.exponent,
                meter_status: None,
            },
        )
        .map_err(ReadError::Capture)?;
    Ok(Accepted { capture, counter })
}
