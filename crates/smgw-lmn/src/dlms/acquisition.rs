pub use crate::Counts;

use super::{
    ClockRange, RowError, protocol,
    rows::{Layout, scaler_unit},
};
use core::fmt;
use protocol::{
    Obis,
    axdr::Data,
    cosem::CaptureObject,
    xdlms::{AttributeDescriptor, SelectiveAccess},
};

use smgw_core::taf15;

/// An authorized meter association with exclusive access between GETs.
/// The host bounds each response and its deadline and validates request correlation.
pub trait AttributeReader {
    type Error;

    /// Identity bound to this association by the caller at commissioning.
    fn meter_id(&self) -> &str;

    /// Read exactly this attribute and selection. Propagate transport and meter refusals.
    fn get(
        &mut self,
        attribute: AttributeDescriptor,
        selection: Option<SelectiveAccess<'_>>,
    ) -> Result<Data<'_>, Self::Error>;
}

/// The meter, profile, and captured objects commissioned for one TAF 15 channel.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    /// The class 3 register value is attribute 2 of this OBIS. Supported units are Wh, varh and m³.
    pub channel: taf15::Channel<'a>,
    /// Class 7 Profile Generic logical name.
    pub profile: Obis,
    /// Distinct captured measurement time. Absent means the registration clock supplies both times.
    pub measured_time: Option<CaptureObject>,
    /// Captured unsigned meter status. Absent means the records carry no meter status.
    pub status: Option<CaptureObject>,
}

/// Why the selected range could not be imported.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError<E> {
    /// The association or destination differs from the commissioned meter/channel.
    WrongSource,
    /// The inclusive selection extends beyond the commissioned destination.
    Window,
    /// The capture period differs from the destination's registration period.
    Period,
    /// The meter changed its capture definitions or scaler during the read.
    MetadataChanged,
    /// Range selector encoding failed.
    Selector(protocol::Error),
    /// A wire value or original record failed validation.
    Row(RowError),
    /// The underlying reader refused a GET or its transport failed.
    Reader(E),
}

impl<E: fmt::Display> fmt::Display for ReadError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongSource => {
                f.write_str("meter identity or channel differs from commissioning")
            }
            Self::Window => f.write_str("clock selection extends beyond the TAF 15 window"),
            Self::Period => {
                f.write_str("meter capture period differs from the commissioned interval")
            }
            Self::MetadataChanged => f.write_str("meter metadata changed during the selected read"),
            Self::Selector(e) => write!(f, "clock selector: {e}"),
            Self::Row(e) => e.fmt(f),
            Self::Reader(e) => write!(f, "meter read: {e}"),
        }
    }
}

impl<E: core::error::Error + 'static> core::error::Error for ReadError<E> {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Reader(e) => Some(e),
            Self::Row(e) => Some(e),
            _ => None,
        }
    }
}

fn metadata<R: AttributeReader>(
    reader: &mut R,
    source: &Source<'_>,
    period: taf15::Period,
) -> Result<(Layout, i8), ReadError<R::Error>> {
    let captures = reader
        .get(AttributeDescriptor::new(7, source.profile, 3), None)
        .map_err(ReadError::Reader)?;
    let layout = Layout::resolve(source, &captures).map_err(ReadError::Row)?;
    let interval = reader
        .get(AttributeDescriptor::new(7, source.profile, 4), None)
        .map_err(ReadError::Reader)?;
    if interval != Data::DoubleLongUnsigned(period.seconds() as u32) {
        return Err(ReadError::Period);
    }
    let register = AttributeDescriptor::new(3, source.channel.obis.into(), 3);
    let scaler = reader.get(register, None).map_err(ReadError::Reader)?;
    Ok((
        layout,
        scaler_unit(source.channel, &scaler).map_err(ReadError::Row)?,
    ))
}

/// Read the inclusive clock range from an existing association. A single-slot range
/// can backfill an instant returned by [`taf15::Profile::missing`]. Exact repeats
/// increment the duplicate count. On error all records and holes stay intact.
///
/// The meter must supply coherent capture metadata and rows for the duration of a read.
/// A range can return fewer rows than requested, including none.
pub fn read_profile<R: AttributeReader, const N: usize>(
    reader: &mut R,
    source: &Source<'_>,
    range: ClockRange,
    destination: &mut taf15::Profile<'_, N>,
) -> Result<Counts, ReadError<R::Error>> {
    if reader.meter_id() != source.channel.meter_id || destination.channel() != source.channel {
        return Err(ReadError::WrongSource);
    }
    let window = destination.window();
    if !window.contains(&range.start()) || !window.contains(&range.end()) {
        return Err(ReadError::Window);
    }

    let header = metadata(reader, source, destination.period())?;
    let mut scratch = [0; 64];
    let selection = range.selection(&mut scratch).map_err(ReadError::Selector)?;
    let buffer = AttributeDescriptor::new(7, source.profile, 2);
    destination.capture_batch(|profile| {
        let rows = reader
            .get(buffer, Some(selection))
            .map_err(ReadError::Reader)?;
        let counts = header
            .0
            .capture(source, profile, range, header.1, &rows)
            .map_err(ReadError::Row)?;
        if header != metadata(reader, source, profile.period())? {
            return Err(ReadError::MetadataChanged);
        }
        if reader.meter_id() != source.channel.meter_id {
            return Err(ReadError::WrongSource);
        }
        Ok(counts)
    })
}
