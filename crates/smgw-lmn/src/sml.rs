//! Import SML (Smart Message Language) readings into a bounded TAF 15 history.
//!
//! [`read_profile_pack`] imports an `SML_GetProfilePack.Res` (TR-03109-1 Anlage IV):
//! the meter's own registered values with their timestamps and status.
//! [`capture_reading`] records the register of a push meter, which has no calendar
//! clock, at a slot timed by the gateway.
//!
//! Decode frames with the [upstream crate](protocol), for example
//! [`protocol::Decoder`] and [`protocol::messages`]. Both importers bind every value to
//! the commissioned [`Source`] and change nothing when they return an error.

/// Upstream SML protocol types.
pub use sml_kit as protocol;

use crate::{Counts, Slot};
use core::{fmt, ops::RangeInclusive};
use protocol::{GetListResponse, GetProfilePackResponse, ListEntry, Obis, SmlValue, Unit};
use smgw_core::taf15;

/// The meter, register and profile commissioned for one TAF 15 channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source<'a> {
    /// The register OBIS and unit (`Wh`, `varh` or `m³`) and the meter's gateway identity.
    pub channel: taf15::Channel<'a>,
    /// The SML server ID the meter answers with, usually 10 bytes.
    pub server_id: &'a [u8],
    /// The profile's single `tree_path` entry, for example `1-0:99.1.0*255`.
    pub profile: Obis,
}

/// Why a meter answer was not imported. The destination is unchanged in every case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// The server ID or destination channel differs from commissioning.
    WrongSource,
    /// The requested range is empty or extends beyond the destination window.
    Window,
    /// The answer names a different profile.
    Profile,
    /// The registration period differs from the destination's.
    Period,
    /// The commissioned register is missing or appears more than once.
    Column,
    /// The register has another unit, no scaler, or the channel unit is unsupported.
    Unit,
    /// A row carries a seconds index instead of a calendar timestamp.
    Time,
    /// A row's time is outside the requested range.
    OutsideRange,
    /// The register value is not an integer.
    Value,
    /// The status does not fit in 32 bits.
    Status,
    /// The answer has more rows than the destination holds.
    TooManyRows,
    /// The reception time lies outside the slot it should fill.
    Slot,
    /// The SML encoding is malformed.
    Decode(protocol::Error),
    /// The destination rejected the slot or a conflicting replay.
    Capture(taf15::Error),
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::WrongSource => "meter server ID or channel differs from commissioning",
            Self::Window => "requested range is empty or outside the TAF 15 window",
            Self::Profile => "the answer names a different profile",
            Self::Period => "meter registration period differs from the commissioned interval",
            Self::Column => "the commissioned register must appear exactly once",
            Self::Unit => "expected the commissioned unit with a scaler",
            Self::Time => "expected a calendar timestamp, not a seconds index",
            Self::OutsideRange => "a row is outside the requested range",
            Self::Value => "expected an integer register value",
            Self::Status => "expected a meter status that fits in 32 bits",
            Self::TooManyRows => "the answer has more rows than the commissioned window",
            Self::Slot => "reception time is outside the slot",
            Self::Decode(e) => return write!(f, "SML: {e}"),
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

impl From<protocol::Error> for ReadError {
    fn from(value: protocol::Error) -> Self {
        Self::Decode(value)
    }
}

fn expected_unit(channel: taf15::Channel<'_>) -> Result<Unit, ReadError> {
    match channel.unit {
        "Wh" => Ok(Unit::WH),
        "varh" => Ok(Unit::VARH),
        "m³" => Ok(Unit::M3),
        _ => Err(ReadError::Unit),
    }
}

fn coefficient(value: SmlValue<'_>) -> Result<i128, ReadError> {
    value.as_integer().ok_or(ReadError::Value)
}

fn status(value: u64) -> Result<u32, ReadError> {
    u32::try_from(value).map_err(|_| ReadError::Status)
}

fn bind<const N: usize>(
    server_id: &[u8],
    source: &Source<'_>,
    destination: &taf15::Profile<'_, N>,
) -> Result<Unit, ReadError> {
    if server_id != source.server_id || destination.channel() != source.channel {
        return Err(ReadError::WrongSource);
    }
    expected_unit(source.channel)
}

/// Import every row of a packed profile within the inclusive UTC `range`.
///
/// The answer must name the commissioned server ID, profile and period, and carry
/// the register once with the commissioned unit. Rows keep the column's scaler
/// exactly and their status. Exact repeats count as duplicates. Any rejected row
/// discards the whole answer.
pub fn read_profile_pack<const N: usize>(
    response: &GetProfilePackResponse<'_>,
    source: &Source<'_>,
    range: RangeInclusive<i64>,
    destination: &mut taf15::Profile<'_, N>,
) -> Result<Counts, ReadError> {
    let unit = bind(response.server_id.as_bytes(), source, destination)?;
    let window = destination.window();
    if range.is_empty() || !window.contains(range.start()) || !window.contains(range.end()) {
        return Err(ReadError::Window);
    }
    let mut path = response.tree_path.iter();
    if !matches!((path.next(), path.next()), (Some(Ok(name)), None) if name == source.profile.0) {
        return Err(ReadError::Profile);
    }
    if i64::from(response.reg_period) != destination.period().seconds() {
        return Err(ReadError::Period);
    }

    let register = Obis(source.channel.obis);
    let mut found = None;
    for (index, column) in response.columns.iter().enumerate() {
        let column = column?;
        if column.obis == register {
            if found.is_some() {
                return Err(ReadError::Column);
            }
            found = Some((index, column));
        }
    }
    let (index, column) = found.ok_or(ReadError::Column)?;
    if column.unit != unit {
        return Err(ReadError::Unit);
    }
    if response.periods.len() > N {
        return Err(ReadError::TooManyRows);
    }

    destination.capture_batch(|batch| {
        let mut counts = Counts::default();
        for period in &response.periods {
            let period = period?;
            let utc = i64::from(period.val_time.unix_seconds().ok_or(ReadError::Time)?);
            if !range.contains(&utc) {
                return Err(ReadError::OutsideRange);
            }
            // The decoder already checked one value per column.
            let value = period.values.iter().nth(index).ok_or(ReadError::Column)??;
            let record = taf15::Record {
                reference_utc: utc,
                measured_utc: utc,
                coefficient: coefficient(value.value)?,
                scale: column.scaler,
                meter_status: Some(status(period.status)?),
            };
            match batch
                .capture(source.channel, record)
                .map_err(ReadError::Capture)?
            {
                taf15::Capture::Inserted => counts.inserted += 1,
                taf15::Capture::Duplicate => counts.duplicates += 1,
            }
        }
        Ok(counts)
    })
}

/// Record the register of a push reading at `slot`.
///
/// Use it for meters that send a `GetListResponse` without a calendar time. The
/// gateway's trusted clock places the reading: `slot.received_utc` must lie in
/// `[reference, reference + period)`. Call it with the first reading received in
/// each slot.
pub fn capture_reading<const N: usize>(
    list: &GetListResponse<'_>,
    source: &Source<'_>,
    slot: Slot,
    destination: &mut taf15::Profile<'_, N>,
) -> Result<taf15::Capture, ReadError> {
    let unit = bind(list.server_id.as_bytes(), source, destination)?;
    if !slot.contains_reception(destination.period().seconds()) {
        return Err(ReadError::Slot);
    }
    let register = Obis(source.channel.obis);
    let mut found: Option<ListEntry<'_>> = None;
    for entry in &list.entries {
        let entry = entry?;
        if entry.obis == register {
            if found.is_some() {
                return Err(ReadError::Column);
            }
            found = Some(entry);
        }
    }
    let entry = found.ok_or(ReadError::Column)?;
    let (Some(entry_unit), Some(scale)) = (entry.unit, entry.scaler) else {
        return Err(ReadError::Unit);
    };
    if entry_unit != unit {
        return Err(ReadError::Unit);
    }
    let record = taf15::Record {
        reference_utc: slot.reference_utc,
        measured_utc: slot.received_utc,
        coefficient: coefficient(entry.value)?,
        scale,
        meter_status: entry.status.map(status).transpose()?,
    };
    destination
        .capture(source.channel, record)
        .map_err(ReadError::Capture)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use protocol::{
        NameList, ProfileColumn, ProfileColumns, ProfilePeriod, ProfilePeriods, ProfileValue,
        ProfileValues, ServerId, Time,
    };
    use std::vec::Vec;

    const FIRST: i64 = 1_700_000_100;
    const SERVER: &[u8] = b"\x0a\x01IMS\x00\x00\x00\x00\x01";
    const PROFILE: Obis = Obis::new(1, 0, 99, 1, 0, 255);
    const PATH: [&[u8]; 1] = [&PROFILE.0];
    const COLUMNS: [ProfileColumn; 2] = [
        ProfileColumn {
            obis: Obis::new(1, 0, 2, 8, 0, 255),
            unit: Unit::WH,
            scaler: 0,
        },
        ProfileColumn {
            obis: Obis::ENERGY_IMPORT,
            unit: Unit::WH,
            scaler: -1,
        },
    ];

    fn source() -> Source<'static> {
        Source {
            channel: taf15::Channel {
                meter_id: "meter",
                obis: Obis::ENERGY_IMPORT.0,
                unit: "Wh",
            },
            server_id: SERVER,
            profile: PROFILE,
        }
    }

    fn profile() -> taf15::Profile<'static, 3> {
        taf15::Profile::new("p", source().channel, taf15::Period::QuarterHour, FIRST).unwrap()
    }

    fn values(import: u64) -> [ProfileValue<'static>; 2] {
        [
            ProfileValue::new(SmlValue::Uint(7)),
            ProfileValue::new(SmlValue::Uint(import)),
        ]
    }

    fn period<'a>(time: Time, values: &'a [ProfileValue<'a>]) -> ProfilePeriod<'a> {
        ProfilePeriod {
            val_time: time,
            status: 0x0800_0104,
            values: ProfileValues::from_slice(values),
            period_signature: None,
        }
    }

    fn response<'a>(periods: &'a [ProfilePeriod<'a>]) -> GetProfilePackResponse<'a> {
        GetProfilePackResponse {
            server_id: ServerId::new(SERVER),
            act_time: Time::Timestamp(FIRST as u32 + 2000),
            reg_period: 900,
            tree_path: NameList::from_slice(&PATH),
            columns: ProfileColumns::from_slice(&COLUMNS),
            periods: ProfilePeriods::from_slice(periods),
            rawdata: None,
            profile_signature: None,
        }
    }

    fn at(slot: i64) -> Time {
        Time::Timestamp((FIRST + slot * 900) as u32)
    }

    const ALL: RangeInclusive<i64> = FIRST..=FIRST + 1800;

    #[test]
    fn a_packed_profile_keeps_scaler_status_and_counts_repeats() {
        let (a, b) = (values(123_400), values(123_415));
        let rows = [period(at(0), &a), period(at(2), &b)];
        let mut history = profile();
        let counts = read_profile_pack(&response(&rows), &source(), ALL, &mut history).unwrap();
        assert_eq!(
            counts,
            Counts {
                inserted: 2,
                duplicates: 0
            }
        );
        assert_eq!(history.missing().collect::<Vec<_>>(), [FIRST + 900]);
        assert_eq!(
            history.records().nth(1),
            Some(&taf15::Record {
                reference_utc: FIRST + 1800,
                measured_utc: FIRST + 1800,
                coefficient: 123_415,
                scale: -1,
                meter_status: Some(0x0800_0104),
            })
        );
        let again = read_profile_pack(&response(&rows), &source(), ALL, &mut history).unwrap();
        assert_eq!(
            again,
            Counts {
                inserted: 0,
                duplicates: 2
            }
        );
    }

    #[test]
    fn a_rejected_last_row_discards_the_whole_answer() {
        let (v, w) = (values(1), values(2));
        let local = Time::LocalTimestamp {
            timestamp: (FIRST + 900) as u32,
            local_offset_minutes: 60,
            season_offset_minutes: 0,
        };
        let cases: [(&[ProfilePeriod<'_>], ReadError); 3] = [
            (
                &[period(at(0), &v), period(local, &v), period(at(3), &v)],
                ReadError::OutsideRange,
            ),
            (
                &[period(at(0), &v), period(Time::SecIndex(42), &v)],
                ReadError::Time,
            ),
            (
                &[period(at(0), &v), period(at(1), &v), period(at(1), &w)],
                ReadError::Capture(taf15::Error::Conflict),
            ),
        ];
        for (rows, expected) in cases {
            let mut history = profile();
            assert_eq!(
                read_profile_pack(&response(rows), &source(), ALL, &mut history),
                Err(expected)
            );
            assert_eq!(history.records().count(), 0);
        }
    }

    #[test]
    fn identity_profile_period_and_unit_bind_the_answer() {
        let v = values(1);
        let rows = [period(at(0), &v)];
        let check = |mutate: &dyn Fn(&mut GetProfilePackResponse<'_>), expected| {
            let mut answer = response(&rows);
            mutate(&mut answer);
            let mut history = profile();
            assert_eq!(
                read_profile_pack(&answer, &source(), ALL, &mut history),
                Err(expected)
            );
            assert_eq!(history.records().count(), 0);
        };
        check(
            &|r| r.server_id = ServerId::new(b"other"),
            ReadError::WrongSource,
        );
        check(
            &|r| r.tree_path = NameList::from_slice(&[]),
            ReadError::Profile,
        );
        const NESTED: [&[u8]; 2] = [&PROFILE.0, &PROFILE.0];
        check(
            &|r| r.tree_path = NameList::from_slice(&NESTED),
            ReadError::Profile,
        );
        check(&|r| r.reg_period = 3600, ReadError::Period);
        check(
            &|r| r.columns = ProfileColumns::from_slice(&COLUMNS[..1]),
            ReadError::Column,
        );
        const TWICE: [ProfileColumn; 2] = [COLUMNS[1], COLUMNS[1]];
        check(
            &|r| r.columns = ProfileColumns::from_slice(&TWICE),
            ReadError::Column,
        );
        const VARH: [ProfileColumn; 2] = [
            COLUMNS[0],
            ProfileColumn {
                unit: Unit::VARH,
                ..COLUMNS[1]
            },
        ];
        check(
            &|r| r.columns = ProfileColumns::from_slice(&VARH),
            ReadError::Unit,
        );

        let mut history = profile();
        let answer = response(&rows);
        assert_eq!(
            read_profile_pack(&answer, &source(), FIRST..=FIRST + 2700, &mut history),
            Err(ReadError::Window)
        );
        #[allow(clippy::reversed_empty_ranges)]
        let empty = FIRST + 900..=FIRST;
        assert_eq!(
            read_profile_pack(&answer, &source(), empty, &mut history),
            Err(ReadError::Window)
        );
        let gas = Source {
            channel: taf15::Channel {
                unit: "kWh",
                ..source().channel
            },
            ..source()
        };
        let mut other =
            taf15::Profile::<3>::new("p", gas.channel, taf15::Period::QuarterHour, FIRST).unwrap();
        assert_eq!(
            read_profile_pack(&answer, &gas, ALL, &mut other),
            Err(ReadError::Unit)
        );
    }

    #[test]
    fn values_status_and_row_count_are_checked() {
        let text = [values(1)[0], ProfileValue::new(SmlValue::Bytes(b"x"))];
        let v = values(1);
        let mut wide = period(at(0), &v);
        wide.status = u64::from(u32::MAX) + 1;
        for (rows, expected) in [
            (&[period(at(0), &text)][..], ReadError::Value),
            (&[wide][..], ReadError::Status),
            (
                &[
                    period(at(0), &v),
                    period(at(1), &v),
                    period(at(2), &v),
                    period(at(2), &v),
                ][..],
                ReadError::TooManyRows,
            ),
        ] {
            let mut history = profile();
            assert_eq!(
                read_profile_pack(&response(rows), &source(), ALL, &mut history),
                Err(expected)
            );
            assert_eq!(history.records().count(), 0);
        }
    }

    fn list<'a>(entries: &'a [ListEntry<'a>]) -> GetListResponse<'a> {
        GetListResponse {
            client_id: None,
            server_id: ServerId::new(SERVER),
            list_name: None,
            act_sensor_time: Some(Time::SecIndex(5)),
            entries: protocol::ListEntries::from_slice(entries),
            list_signature: None,
            act_gateway_time: None,
        }
    }

    #[test]
    fn a_push_reading_fills_the_slot_its_reception_falls_in() {
        let entries = [
            ListEntry::bytes(Obis::MANUFACTURER, b"IMS"),
            ListEntry {
                status: Some(0x0182),
                ..ListEntry::unsigned(Obis::ENERGY_IMPORT, Unit::WH, -1, 98_765)
            },
        ];
        let mut history = profile();
        let slot = |received_utc| Slot {
            reference_utc: FIRST + 900,
            received_utc,
        };
        for received in [FIRST + 899, FIRST + 1800] {
            assert_eq!(
                capture_reading(&list(&entries), &source(), slot(received), &mut history),
                Err(ReadError::Slot)
            );
        }
        assert_eq!(
            capture_reading(&list(&entries), &source(), slot(FIRST + 1799), &mut history),
            Ok(taf15::Capture::Inserted)
        );
        assert_eq!(
            history.records().next(),
            Some(&taf15::Record {
                reference_utc: FIRST + 900,
                measured_utc: FIRST + 1799,
                coefficient: 98_765,
                scale: -1,
                meter_status: Some(0x0182),
            })
        );
        assert_eq!(
            capture_reading(&list(&entries), &source(), slot(FIRST + 1799), &mut history),
            Ok(taf15::Capture::Duplicate)
        );
    }

    #[test]
    fn a_push_reading_needs_the_commissioned_meter_register_and_unit() {
        let good = ListEntry::number(Obis::ENERGY_IMPORT, Unit::WH, 0, 1);
        let slot = Slot {
            reference_utc: FIRST,
            received_utc: FIRST,
        };
        let cases: [(&[ListEntry<'_>], ReadError); 5] = [
            (
                &[ListEntry::number(Obis::ENERGY_EXPORT, Unit::WH, 0, 1)],
                ReadError::Column,
            ),
            (&[good, good], ReadError::Column),
            (
                &[ListEntry::number(Obis::ENERGY_IMPORT, Unit::VARH, 0, 1)],
                ReadError::Unit,
            ),
            (
                &[ListEntry {
                    scaler: None,
                    ..good
                }],
                ReadError::Unit,
            ),
            (
                &[ListEntry {
                    value: SmlValue::Bool(true),
                    ..good
                }],
                ReadError::Value,
            ),
        ];
        for (entries, expected) in cases {
            let mut history = profile();
            assert_eq!(
                capture_reading(&list(entries), &source(), slot, &mut history),
                Err(expected)
            );
            assert_eq!(history.records().count(), 0);
        }
        let only = [good];
        let mut other = list(&only);
        other.server_id = ServerId::new(b"\x0a\x01IMS\x00\x00\x00\x00\x02");
        assert_eq!(
            capture_reading(&other, &source(), slot, &mut profile()),
            Err(ReadError::WrongSource)
        );
    }
}
