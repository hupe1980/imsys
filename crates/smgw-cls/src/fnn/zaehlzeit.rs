//! Expand a grid operator's Zählzeitdefinition into the UTC windows a
//! [`TariffSchedule`](super::tariff::TariffSchedule) looks up.
//!
//! The operator publishes Module 3 bands in Berlin local time, by month, day
//! group and holiday (BDEW Anwendungshilfe Modul 3 v1.1). [`metering`] resolves
//! that calendar, including both daylight-saving changes; this module walks it
//! minute by minute, because registers change only on whole minutes, and
//! merges equal minutes into windows. The allocation-free lookup stays on the
//! gateway side.
//!
//! ```
//! use smgw_cls::fnn::tariff::{TariffLevel, TariffSchedule};
//! use smgw_cls::fnn::zaehlzeit::{self, metering};
//! use metering::billing::zaehlzeit::{Quarter, Zaehlzeitdefinition};
//! use metering::jiff::civil::date;
//!
//! // HT 17:00–20:00 and NT 00:00–06:00 Berlin in Q1 and Q4, ST otherwise.
//! let definition = Zaehlzeitdefinition::modul_3(
//!     "NB-14A-3", date(2026, 1, 1), (17 * 60, 20 * 60), (0, 6 * 60), &[Quarter::Q1, Quarter::Q4],
//! )?;
//! let monday = 1_767_571_200; // 2026-01-05T00:00Z, 01:00 in Berlin
//! let windows = zaehlzeit::tariff_windows(&definition, monday, monday + 86_400)?;
//! let schedule = TariffSchedule::new(&windows)?;
//! assert_eq!(schedule.active_at(monday).unwrap().level, TariffLevel::Low);
//! assert_eq!(schedule.active_at(monday + 16 * 3600).unwrap().level, TariffLevel::High);
//! assert_eq!(windows.len(), 5); // NT, ST, HT, ST, NT from 23:00Z
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
use super::tariff::{TariffLevel, TariffWindow};
use core::fmt;
pub use metering;
use metering::billing::zaehlzeit::{HT, NT, ST, Zaehlzeitdefinition};
use metering::jiff::Timestamp;

/// The longest span one call expands: a leap year and a margin for the day
/// boundaries around it.
pub const MAX_SPAN_SECONDS: i64 = 370 * 86_400;

/// Why a definition cannot be expanded over the requested span.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExpandError {
    /// The span is empty, longer than [`MAX_SPAN_SECONDS`], not on whole
    /// minutes or outside the representable time range.
    Span,
    /// No window and no fallback covers this minute, or the definition is not
    /// valid on its Berlin day. A schedule has no gaps.
    Uncovered { utc: i64 },
    /// The register is not one of Module 3's `HT`, `NT` or `ST`.
    Register { utc: i64, register: String },
}

impl fmt::Display for ExpandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Span => f.write_str(
                "the span must be non-empty, on whole minutes and at most 370 days long",
            ),
            Self::Uncovered { utc } => write!(f, "the definition covers no register at {utc}"),
            Self::Register { utc, register } => {
                write!(f, "register {register:?} at {utc} is not HT, NT or ST")
            }
        }
    }
}

impl std::error::Error for ExpandError {}

/// The consecutive windows of `definition` over `[start_utc, end_utc)`, ready
/// for [`TariffSchedule::new`](super::tariff::TariffSchedule::new).
pub fn tariff_windows(
    definition: &Zaehlzeitdefinition,
    start_utc: i64,
    end_utc: i64,
) -> Result<Vec<TariffWindow>, ExpandError> {
    let span = end_utc.checked_sub(start_utc).ok_or(ExpandError::Span)?;
    if span <= 0 || span > MAX_SPAN_SECONDS || start_utc % 60 != 0 || end_utc % 60 != 0 {
        return Err(ExpandError::Span);
    }
    let mut windows: Vec<TariffWindow> = Vec::new();
    for utc in (start_utc..end_utc).step_by(60) {
        let at = Timestamp::from_second(utc).map_err(|_| ExpandError::Span)?;
        let level = match definition.register_for(at) {
            Some(HT) => TariffLevel::High,
            Some(NT) => TariffLevel::Low,
            Some(ST) => TariffLevel::Standard,
            Some(other) => {
                return Err(ExpandError::Register {
                    utc,
                    register: other.to_owned(),
                });
            }
            None => return Err(ExpandError::Uncovered { utc }),
        };
        match windows.last_mut() {
            Some(last) if last.level == level => last.end_utc = utc + 60,
            _ => windows.push(TariffWindow {
                start_utc: utc,
                end_utc: utc + 60,
                level,
            }),
        }
    }
    Ok(windows)
}
