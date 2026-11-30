//! Concrete COSEM clocks and inclusive Profile Generic range selection.
#[cfg(any(feature = "acquisition", test))]
use dlms_cosem_kit::axdr::Data;

use core::fmt;
use dlms_cosem_kit::{axdr::DateTime, codec, cosem::RangeDescriptor, xdlms::SelectiveAccess};

/// Why a meter timestamp or requested interval cannot identify whole UTC seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockError {
    Encoding,
    Calendar,
    Deviation,
    Status,
    Fraction,
    ReversedRange,
}

impl fmt::Display for ClockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Encoding => "expected a COSEM date-time or twelve clock octets",
            Self::Calendar => "expected a concrete COSEM date and time with a consistent weekday",
            Self::Deviation => "clock requires a known UTC deviation within 720 minutes",
            Self::Status => {
                "clock status must be valid with only the daylight-saving flag permitted"
            }
            Self::Fraction => "whole-second records require zero or unspecified hundredths",
            Self::ReversedRange => "the clock range ends before it starts",
        })
    }
}

impl core::error::Error for ClockError {}

fn checked_seconds(clock: DateTime) -> Result<i64, ClockError> {
    if !(-720..=720).contains(&clock.deviation) {
        return Err(ClockError::Deviation);
    }
    if !matches!(clock.status.0, 0 | 0x80) {
        return Err(ClockError::Status);
    }
    if !matches!(clock.hundredths, 0 | 0xff) {
        return Err(ClockError::Fraction);
    }
    let utc = clock.to_unix_seconds().ok_or(ClockError::Calendar)?;
    // ISO weekday describes the meter's local civil date; 1970-01-01 was Thursday.
    let local = utc - i64::from(clock.deviation) * 60;
    let weekday = (local.div_euclid(86_400) + 3).rem_euclid(7) + 1;
    if clock.day_of_week != 0xff && i64::from(clock.day_of_week) != weekday {
        return Err(ClockError::Calendar);
    }
    Ok(utc)
}

#[cfg(any(feature = "acquisition", test))]
pub(super) fn utc_seconds(data: &Data<'_>) -> Result<i64, ClockError> {
    let clock = match data {
        Data::DateTime(clock) => *clock,
        Data::OctetString(bytes) => {
            DateTime::from_bytes((*bytes).try_into().map_err(|_| ClockError::Encoding)?)
        }
        _ => return Err(ClockError::Encoding),
    };
    checked_seconds(clock)
}

/// A concrete UTC clock for `utc`: years 0 to 65 534, the wildcard year excluded.
pub(crate) fn utc_clock(utc: i64) -> Result<DateTime, ClockError> {
    DateTime::from_unix_seconds(utc).ok_or(ClockError::Calendar)
}

/// An inclusive clock selection. A single registration slot has identical endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockRange {
    from: DateTime,
    to: DateTime,
    start: i64,
    end: i64,
}

impl ClockRange {
    /// Select by concrete meter clocks, retaining their civil fields and UTC deviations on the wire.
    pub fn new(from: DateTime, to: DateTime) -> Result<Self, ClockError> {
        let start = checked_seconds(from)?;
        let end = checked_seconds(to)?;
        if start > end {
            return Err(ClockError::ReversedRange);
        }
        Ok(Self {
            from,
            to,
            start,
            end,
        })
    }

    /// Select by UTC seconds, for example a slot from `taf15::Profile::missing`.
    pub fn from_unix(first: i64, last: i64) -> Result<Self, ClockError> {
        Self::new(utc_clock(first)?, utc_clock(last)?)
    }

    /// The first reference second included in the request.
    pub fn start(self) -> i64 {
        self.start
    }

    /// The last reference second included in the request.
    pub fn end(self) -> i64 {
        self.end
    }

    /// Whether the request includes this reference second.
    pub fn contains(self, utc: i64) -> bool {
        (self.start..=self.end).contains(&utc)
    }

    /// Encode selector 1 over the standard clock, requesting every capture column.
    pub fn selection(self, buf: &mut [u8]) -> codec::Result<SelectiveAccess<'_>> {
        RangeDescriptor::by_clock(self.from, self.to).to_selective_access(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dlms_cosem_kit::axdr::ClockStatus;

    #[test]
    fn normalizes_known_offset_without_applying_dst_twice() {
        let mut clock = DateTime::from_civil(1970, 1, 1, 0, 59, 59, 60).unwrap();
        clock.status = ClockStatus(0x80);
        assert_eq!(utc_seconds(&Data::DateTime(clock)), Ok(-1));
        assert_eq!(utc_seconds(&Data::OctetString(&clock.to_bytes())), Ok(-1));
        clock.day_of_week = 0xff;
        clock.hundredths = 0;
        assert_eq!(checked_seconds(clock), Ok(-1));
    }

    #[test]
    fn refuses_ambiguous_or_lossy_clocks() {
        let clock = DateTime::from_civil(2024, 2, 29, 12, 0, 0, 0).unwrap();
        for bad in [
            DateTime {
                year: 2023,
                ..clock
            },
            DateTime {
                month: 0xff,
                ..clock
            },
            DateTime {
                day_of_week: 3,
                ..clock
            },
            DateTime {
                day_of_week: 8,
                ..clock
            },
            DateTime {
                second: 60,
                ..clock
            },
            DateTime {
                hundredths: 1,
                ..clock
            },
            DateTime {
                deviation: i16::MIN,
                ..clock
            },
            DateTime {
                deviation: 721,
                ..clock
            },
            DateTime {
                deviation: -721,
                ..clock
            },
        ] {
            assert!(checked_seconds(bad).is_err(), "{bad:?}");
        }
        for status in [1, 2, 4, 8, 0x10, 0xff] {
            assert_eq!(
                checked_seconds(DateTime {
                    status: ClockStatus(status),
                    ..clock
                }),
                Err(ClockError::Status)
            );
        }
        assert_eq!(
            utc_seconds(&Data::OctetString(&[0; 11])),
            Err(ClockError::Encoding)
        );
        assert_eq!(utc_seconds(&Data::Long64(0)), Err(ClockError::Encoding));
    }

    #[test]
    fn range_selects_both_endpoints_and_checks_the_wire_calendar() {
        for (year, month, day) in [
            (0, 1, 1),
            (1900, 3, 1),
            (1969, 12, 31),
            (2000, 2, 29),
            (2024, 2, 29),
            (65534, 12, 31),
        ] {
            let first = DateTime::from_civil(year, month, day, 0, 0, 0, 0).unwrap();
            let last = DateTime::from_civil(year, month, day, 23, 59, 59, 0).unwrap();
            let start = checked_seconds(first).unwrap();
            let end = checked_seconds(last).unwrap();
            let range = ClockRange::from_unix(start, end).unwrap();
            assert_eq!((range.start(), range.end()), (start, end));
            assert!(range.contains(start) && range.contains(end));
            assert!(!range.contains(start - 1) && !range.contains(end + 1));
            let mut bytes = [0; 64];
            let selected = range.selection(&mut bytes).unwrap();
            assert_eq!(selected.selector, 1);
            let fields = selected.parameters.as_structure().unwrap();
            let mut expected_start = first;
            expected_start.hundredths = 0;
            assert_eq!(
                fields.get(1).unwrap(),
                Data::OctetString(&expected_start.to_bytes())
            );
            assert_eq!(utc_seconds(&fields.get(2).unwrap()), Ok(end));
        }
        assert!(ClockRange::from_unix(0, 0).unwrap().contains(0));
        assert_eq!(ClockRange::from_unix(1, 0), Err(ClockError::ReversedRange));
        for outside in [i64::MIN, i64::MAX] {
            assert!(ClockRange::from_unix(outside, outside).is_err());
        }
    }
}
