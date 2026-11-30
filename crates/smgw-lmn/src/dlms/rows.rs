//! Match Profile Generic capture objects to a TAF 15 register and decode its rows.

use super::{ClockRange, Counts, Source, clock};
use core::fmt;
use dlms_cosem_kit::{
    Obis,
    axdr::{Data, Unit},
    codec::{self, ErrorKind},
    cosem::{CaptureObject, MAX_COLUMNS, ProfileBuffer},
};
use smgw_core::taf15;

/// A failure while interpreting meter metadata or importing a bounded page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowError {
    /// A malformed encoded value, or an invalid compressed row.
    Codec(codec::Error),
    /// The capture list is malformed, exceeds the column bound or repeats a descriptor.
    CaptureObjects,
    /// The meter omitted a commissioned object or two commissioned fields coincide.
    ColumnMapping,
    /// The register has an invalid scaler/unit structure or a different unit.
    ScalerUnit,
    /// The returned page exceeds the destination profile's row bound.
    TooManyRows,
    /// A row contains more cells than the capture list.
    RowWidth,
    /// The register needs an exact signed or unsigned integer.
    RegisterValue,
    /// The status needs an unsigned value representable in 32 bits.
    MeterStatus,
    /// A captured time cannot be interpreted at whole-second resolution.
    Clock(clock::ClockError),
    /// The returned clock is outside the inclusive selection.
    OutsideRange,
    /// The destination rejected the channel, slot or a conflicting replay.
    Capture(taf15::Error),
}

impl fmt::Display for RowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Codec(e) => e.fmt(f),
            Self::Clock(e) => e.fmt(f),
            Self::Capture(e) => e.fmt(f),
            Self::CaptureObjects => f.write_str("expected a bounded list of unique, typed capture objects"),
            Self::ColumnMapping => f.write_str("the commissioned clock, register and optional columns must be present and distinct"),
            Self::ScalerUnit => f.write_str("expected a signed scaler and the commissioned COSEM unit"),
            Self::TooManyRows => f.write_str("the page has more rows than the commissioned window"),
            Self::RowWidth => f.write_str("a profile row has columns beyond the capture list"),
            Self::RegisterValue => f.write_str("expected a signed or unsigned integer register value"),
            Self::MeterStatus => f.write_str("expected an unsigned meter status that fits in 32 bits"),
            Self::OutsideRange => f.write_str("a reference timestamp is outside the requested clock range"),
        }
    }
}

impl core::error::Error for RowError {}

impl From<codec::Error> for RowError {
    fn from(value: codec::Error) -> Self {
        Self::Codec(value)
    }
}

pub(super) fn scaler_unit(channel: taf15::Channel<'_>, data: &Data<'_>) -> Result<i8, RowError> {
    let expected = match channel.unit {
        "Wh" => Unit::WATT_HOUR,
        "varh" => Unit::VAR_HOUR,
        "m³" => Unit::CUBIC_METRE,
        _ => return Err(RowError::ScalerUnit),
    };
    let fields = data
        .as_structure()
        .filter(|v| v.len() == 2)
        .ok_or(RowError::ScalerUnit)?;
    match (fields.get(0)?, fields.get(1)?) {
        (Data::Integer(scale), Data::Enum(unit)) if Unit(unit) == expected => Ok(scale),
        _ => Err(RowError::ScalerUnit),
    }
}

fn capture_object(encoded: Data<'_>) -> Result<CaptureObject, RowError> {
    let fields = encoded
        .as_structure()
        .filter(|v| v.len() == 4)
        .ok_or(RowError::CaptureObjects)?;
    let (
        Data::LongUnsigned(class),
        Data::OctetString(name),
        Data::Integer(attribute),
        Data::LongUnsigned(index),
    ) = (
        fields.get(0)?,
        fields.get(1)?,
        fields.get(2)?,
        fields.get(3)?,
    )
    else {
        return Err(RowError::CaptureObjects);
    };
    let name = Obis::from_bytes(name.try_into().map_err(|_| RowError::CaptureObjects)?);
    Ok(CaptureObject::new(class, name, attribute, index))
}

/// Equality compares every advertised descriptor in capture order, including ignored columns.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Layout {
    objects: [CaptureObject; MAX_COLUMNS],
    width: usize,
    clock: usize,
    value: usize,
    measured: Option<usize>,
    status: Option<usize>,
}

impl Layout {
    pub(super) fn resolve(source: &Source<'_>, data: &Data<'_>) -> Result<Self, RowError> {
        let list = data
            .as_array()
            .filter(|v| v.len() <= MAX_COLUMNS)
            .ok_or(RowError::CaptureObjects)?;
        let mut objects = [CaptureObject::clock(); MAX_COLUMNS];
        for (index, item) in list.iter().enumerate() {
            let object = capture_object(item?)?;
            if objects[..index].contains(&object) {
                return Err(RowError::CaptureObjects);
            }
            objects[index] = object;
        }

        let position = |object: CaptureObject| {
            objects[..list.len()]
                .iter()
                .position(|item| *item == object)
                .ok_or(RowError::ColumnMapping)
        };
        let clock = position(CaptureObject::clock())?;
        let value = position(CaptureObject::new(3, source.channel.obis.into(), 2, 0))?;
        let measured = source.measured_time.map(position).transpose()?;
        let status = source.status.map(position).transpose()?;
        if [measured, status]
            .into_iter()
            .flatten()
            .any(|col| col == clock || col == value)
            || (status.is_some() && status == measured)
        {
            return Err(RowError::ColumnMapping);
        }
        Ok(Self {
            objects,
            width: list.len(),
            clock,
            value,
            measured,
            status,
        })
    }

    /// Called by the enclosing import transaction, which rolls back a rejected page.
    pub(super) fn capture<const N: usize>(
        &self,
        source: &Source<'_>,
        profile: &mut taf15::CaptureBatch<'_, '_, N>,
        range: ClockRange,
        scale: i8,
        rows: &Data<'_>,
    ) -> Result<Counts, RowError> {
        let buffer = ProfileBuffer::new(rows)?;
        if buffer.len() > N {
            return Err(RowError::TooManyRows);
        }
        let mut cells = Cells::default();
        let mut counts = Counts {
            inserted: 0,
            duplicates: 0,
        };
        let mut domain_error = None;
        let decoded = buffer.for_each_cell(self.width, |_, column, data| {
            if column == self.clock {
                cells.clock = Some(data);
            } else if column == self.value {
                cells.value = Some(data);
            } else if Some(column) == self.measured {
                cells.measured = Some(data);
            } else if Some(column) == self.status {
                cells.status = Some(data);
            }
            if column + 1 == self.width {
                let outcome = cells.record(scale, range).and_then(|record| {
                    profile
                        .capture(source.channel, record)
                        .map_err(RowError::Capture)
                });
                match outcome {
                    Ok(taf15::Capture::Inserted) => counts.inserted += 1,
                    Ok(taf15::Capture::Duplicate) => counts.duplicates += 1,
                    Err(error) => {
                        // Stop the upstream visitor and preserve the gateway's detailed error.
                        domain_error = Some(error);
                        return Err(codec::Error::new(ErrorKind::InvalidValue, 0));
                    }
                }
            }
            Ok(())
        });
        if let Err(wire) = decoded {
            if let Some(error) = domain_error {
                return Err(error);
            }
            // The strict visitor reports InvalidValue for several conditions. Inspect
            // the failed row only on error to preserve the more specific diagnostic.
            if wire.kind == ErrorKind::InvalidValue
                && buffer
                    .raw_rows()
                    .nth(counts.inserted + counts.duplicates)
                    .is_some_and(|row| row.is_ok_and(|cells| cells.len() > self.width))
            {
                return Err(RowError::RowWidth);
            }
            return Err(RowError::Codec(wire));
        }
        Ok(counts)
    }
}

#[derive(Default)]
struct Cells<'a> {
    clock: Option<Data<'a>>,
    value: Option<Data<'a>>,
    measured: Option<Data<'a>>,
    status: Option<Data<'a>>,
}

impl Cells<'_> {
    fn record(&self, scale: i8, range: ClockRange) -> Result<taf15::Record, RowError> {
        let reference_utc = clock::utc_seconds(self.clock.as_ref().ok_or(RowError::ColumnMapping)?)
            .map_err(RowError::Clock)?;
        if !range.contains(reference_utc) {
            return Err(RowError::OutsideRange);
        }
        let measured_utc = self
            .measured
            .as_ref()
            .map(clock::utc_seconds)
            .transpose()
            .map_err(RowError::Clock)?
            .unwrap_or(reference_utc);
        let value = self.value.as_ref().ok_or(RowError::ColumnMapping)?;
        Ok(taf15::Record {
            reference_utc,
            measured_utc,
            coefficient: coefficient(value)?,
            scale,
            meter_status: self.status.as_ref().map(meter_status).transpose()?,
        })
    }
}

fn coefficient(value: &Data<'_>) -> Result<i128, RowError> {
    Ok(match *value {
        Data::Integer(n) => i128::from(n),
        Data::Long(n) => i128::from(n),
        Data::DoubleLong(n) => i128::from(n),
        Data::Long64(n) => i128::from(n),
        Data::Unsigned(n) => i128::from(n),
        Data::LongUnsigned(n) => i128::from(n),
        Data::DoubleLongUnsigned(n) => i128::from(n),
        Data::Long64Unsigned(n) => i128::from(n),
        _ => return Err(RowError::RegisterValue),
    })
}

fn meter_status(value: &Data<'_>) -> Result<u32, RowError> {
    match *value {
        Data::Unsigned(n) => Ok(u32::from(n)),
        Data::LongUnsigned(n) => Ok(u32::from(n)),
        Data::DoubleLongUnsigned(n) => Ok(n),
        Data::Long64Unsigned(n) => u32::try_from(n).map_err(|_| RowError::MeterStatus),
        _ => Err(RowError::MeterStatus),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlms_cosem_kit::{
        axdr::DateTime,
        codec::{Encode, SliceWriter, Writer},
    };

    const FIRST: i64 = 946_684_800;
    const REGISTER: CaptureObject = CaptureObject::new(3, Obis::new(1, 0, 1, 8, 0, 255), 2, 0);
    const MEASURED: CaptureObject = CaptureObject::new(1, Obis::new(0, 0, 96, 7, 0, 255), 2, 0);
    const STATUS: CaptureObject = CaptureObject::new(1, Obis::new(0, 0, 96, 5, 0, 255), 2, 0);

    fn source() -> Source<'static> {
        Source {
            channel: taf15::Channel {
                meter_id: "meter",
                obis: REGISTER.logical_name.into(),
                unit: "Wh",
            },
            profile: Obis::new(1, 0, 99, 1, 0, 255),
            measured_time: None,
            status: None,
        }
    }

    fn descriptors(source: &Source<'_>, objects: &[CaptureObject]) -> Result<Layout, RowError> {
        let mut bytes = [0; 512];
        let mut out = SliceWriter::new(&mut bytes);
        out.write_bytes(&[1, objects.len() as u8])?;
        for object in objects {
            object.encode(&mut out)?;
        }
        Layout::resolve(source, &Data::from_bytes_in(out.as_slice())?)
    }

    fn sample(minute: u8, second: u8) -> Data<'static> {
        Data::DateTime(DateTime::from_civil(2000, 1, 1, 0, minute, second, 0).unwrap())
    }

    fn test_page<'buf>(buf: &'buf mut [u8], rows: &[&[Data<'_>]]) -> Data<'buf> {
        let mut writer = SliceWriter::new(buf);
        writer.write_bytes(&[1, rows.len() as u8]).unwrap();
        for row in rows {
            writer.write_bytes(&[2, row.len() as u8]).unwrap();
            for cell in *row {
                cell.encode(&mut writer).unwrap();
            }
        }
        Data::from_bytes_in(writer.finish()).unwrap()
    }

    #[test]
    fn reordered_compressed_columns_preserve_both_clocks_and_raw_status() {
        let source = Source {
            measured_time: Some(MEASURED),
            status: Some(STATUS),
            ..source()
        };
        let layout = descriptors(
            &source,
            &[REGISTER, MEASURED, CaptureObject::clock(), STATUS],
        )
        .unwrap();
        let mut profile =
            taf15::Profile::<3>::new("history", source.channel, taf15::Period::QuarterHour, FIRST)
                .unwrap();
        let range = ClockRange::from_unix(FIRST, FIRST + 1800).unwrap();
        let mut storage = [0; 256];
        let rows = test_page(
            &mut storage,
            &[
                &[
                    Data::Long(200),
                    sample(0, 1),
                    sample(0, 0),
                    Data::DoubleLongUnsigned(0x80ff),
                ],
                // Delta-encoded register, then a trailing omitted status.
                &[Data::DeltaLong(-3), sample(15, 1), sample(15, 0)],
                // Register and status repeat with explicit null-data.
                &[Data::Null, sample(30, 1), sample(30, 0), Data::Null],
            ],
        );
        let result = profile
            .capture_batch(|batch| layout.capture(&source, batch, range, -3, &rows))
            .unwrap();
        assert_eq!((result.inserted, result.duplicates), (3, 0));
        for (i, record) in profile.records().enumerate() {
            let reference = FIRST + i as i64 * 900;
            assert_eq!(
                *record,
                taf15::Record {
                    reference_utc: reference,
                    measured_utc: reference + 1,
                    coefficient: [200, 197, 197][i],
                    scale: -3,
                    meter_status: Some(0x80ff),
                }
            );
        }
        let repeat = profile
            .capture_batch(|batch| layout.capture(&source, batch, range, -3, &rows))
            .unwrap();
        assert_eq!((repeat.inserted, repeat.duplicates), (0, 3));
    }

    #[test]
    fn minimal_profile_preserves_unsigned_64_bit_energy_and_absent_status() {
        let source = source();
        let layout = descriptors(&source, &[CaptureObject::clock(), REGISTER]).unwrap();
        let mut profile =
            taf15::Profile::<1>::new("p", source.channel, taf15::Period::QuarterHour, FIRST)
                .unwrap();
        let range = ClockRange::from_unix(FIRST, FIRST).unwrap();
        let mut storage = [0; 64];
        let rows = test_page(
            &mut storage,
            &[&[sample(0, 0), Data::Long64Unsigned(u64::MAX)]],
        );
        profile
            .capture_batch(|batch| layout.capture(&source, batch, range, 0, &rows))
            .unwrap();
        assert_eq!(
            profile.records().next(),
            Some(&taf15::Record {
                reference_utc: FIRST,
                measured_utc: FIRST,
                coefficient: i128::from(u64::MAX),
                scale: 0,
                meter_status: None,
            })
        );
    }

    #[test]
    fn numeric_columns_keep_full_integer_width_and_reject_other_wire_types() {
        assert_eq!(
            coefficient(&Data::Long64(i64::MIN)),
            Ok(i128::from(i64::MIN))
        );
        assert_eq!(
            coefficient(&Data::Long64Unsigned(u64::MAX)),
            Ok(i128::from(u64::MAX))
        );
        for bad in [Data::Enum(42), Data::Float32(42.0), Data::Bcd(42)] {
            assert_eq!(coefficient(&bad), Err(RowError::RegisterValue));
        }
        assert_eq!(
            meter_status(&Data::DoubleLongUnsigned(u32::MAX)),
            Ok(u32::MAX)
        );
        assert_eq!(
            meter_status(&Data::Long64Unsigned(u64::MAX)),
            Err(RowError::MeterStatus)
        );
        assert_eq!(meter_status(&Data::Integer(-1)), Err(RowError::MeterStatus));
    }

    #[test]
    fn scaler_units_and_capture_definitions_require_the_commissioned_wire_types() {
        let channel = source().channel;
        let scaler = |bytes: &[u8]| scaler_unit(channel, &Data::from_bytes_in(bytes).unwrap());
        assert_eq!(scaler(&[2, 2, 15, 0x80, 22, 30]), Ok(-128));
        assert_eq!(scaler(&[2, 2, 15, 0, 17, 30]), Err(RowError::ScalerUnit));
        assert_eq!(scaler(&[2, 2, 15, 0, 22, 27]), Err(RowError::ScalerUnit));
        assert_eq!(scaler(&[2, 3, 15, 0, 22, 30, 0]), Err(RowError::ScalerUnit));
        let gas = taf15::Channel {
            unit: "m³",
            ..channel
        };
        let corrected = Data::from_bytes_in(&[2, 2, 15, 0, 22, 14]).unwrap();
        assert_eq!(scaler_unit(gas, &corrected), Err(RowError::ScalerUnit));
        let ordinary = Data::from_bytes_in(&[2, 2, 15, 0, 22, 13]).unwrap();
        assert_eq!(scaler_unit(gas, &ordinary), Ok(0));

        let source = source();
        assert_eq!(
            descriptors(&source, &[CaptureObject::clock()]),
            Err(RowError::ColumnMapping)
        );
        assert_eq!(
            descriptors(&source, &[CaptureObject::clock(), REGISTER, REGISTER]),
            Err(RowError::CaptureObjects)
        );
        assert_eq!(
            descriptors(
                &Source {
                    status: Some(REGISTER),
                    ..source
                },
                &[CaptureObject::clock(), REGISTER]
            ),
            Err(RowError::ColumnMapping)
        );
        let mut bytes = [0; 32];
        let mut out = SliceWriter::new(&mut bytes);
        REGISTER.encode(&mut out).unwrap();
        let encoded = out.finish();
        // Signed class-id encodes the same number but is a different field type.
        encoded[2] = 16;
        assert_eq!(
            capture_object(Data::from_bytes_in(encoded).unwrap()),
            Err(RowError::CaptureObjects)
        );
    }

    #[test]
    fn invalid_page_shape_base_and_selected_range_leave_first_slot_empty() {
        let source = source();
        let layout = descriptors(&source, &[CaptureObject::clock(), REGISTER]).unwrap();
        let range = ClockRange::from_unix(FIRST, FIRST).unwrap();
        let mut profile =
            taf15::Profile::<1>::new("p", source.channel, taf15::Period::QuarterHour, FIRST)
                .unwrap();
        let mut storage = [0; 128];
        for (rows, expected) in [
            (
                &[&[sample(0, 0), Data::Unsigned(1), Data::Null][..]][..],
                RowError::RowWidth,
            ),
            (
                &[&[sample(15, 0), Data::Unsigned(1)][..]][..],
                RowError::OutsideRange,
            ),
            (
                &[&[sample(0, 0), Data::Unsigned(1)][..], &[][..]][..],
                RowError::TooManyRows,
            ),
        ] {
            let page = test_page(&mut storage, rows);
            let outcome =
                profile.capture_batch(|batch| layout.capture(&source, batch, range, 0, &page));
            assert_eq!(outcome.unwrap_err(), expected);
        }
        let delta = test_page(&mut storage, &[&[sample(0, 0), Data::DeltaInteger(1)]]);
        assert!(matches!(
            profile.capture_batch(|batch| layout.capture(&source, batch, range, 0, &delta)),
            Err(RowError::Codec(_))
        ));
        assert_eq!(profile.missing().next(), Some(FIRST));
    }
}
