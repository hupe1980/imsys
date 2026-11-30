#![no_std]
#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

mod display;
pub use display::DisplayPeriod;

use core::fmt;

/// A cumulative import register observation. One deci-Wh equals 0.1 Wh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reading {
    pub utc: i64,
    pub import_dwh: u32,
}

/// A rejected operation leaves every existing observation intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    EmptyIdentity,
    ZeroCapacity,
    TimeOrder,
    RegisterOverflow,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::EmptyIdentity => "meter identity must contain a non-whitespace character",
            Self::ZeroCapacity => "history needs at least one observation",
            Self::TimeOrder => "observation time must increase",
            Self::RegisterOverflow => "import register would overflow",
        })
    }
}
impl core::error::Error for Error {}

/// A virtual electricity meter with an exact import register and N retained observations.
#[derive(Clone, Debug)]
pub struct Meter<'a, const N: usize> {
    id: &'a str,
    rows: [Reading; N],
    next: usize,
    len: usize,
}

impl<'a, const N: usize> Meter<'a, N> {
    /// Maximum number of local register observations.
    pub const CAPACITY: usize = N;

    /// Start with one observed opening register value.
    pub fn new(id: &'a str, utc: i64, import_dwh: u32) -> Result<Self, Error> {
        if N == 0 {
            return Err(Error::ZeroCapacity);
        }
        if id.trim().is_empty() {
            return Err(Error::EmptyIdentity);
        }
        Ok(Self {
            id,
            rows: [Reading { utc, import_dwh }; N],
            next: 1 % N,
            len: 1,
        })
    }

    pub fn id(&self) -> &'a str {
        self.id
    }

    /// Most recently observed register, including the opening value.
    pub fn current(&self) -> Reading {
        self.rows[self.next.checked_sub(1).unwrap_or(N - 1)]
    }

    /// Add measured consumption. A successful observation may evict the oldest row.
    pub fn advance(&mut self, utc: i64, delta_dwh: u32) -> Result<Reading, Error> {
        let last = self.current();
        if utc <= last.utc {
            return Err(Error::TimeOrder);
        }
        let import_dwh = last
            .import_dwh
            .checked_add(delta_dwh)
            .ok_or(Error::RegisterOverflow)?;
        let reading = Reading { utc, import_dwh };
        self.rows[self.next] = reading;
        self.next = (self.next + 1) % N;
        self.len = (self.len + 1).min(N);
        Ok(reading)
    }

    /// Retained observations from oldest to newest.
    pub fn readings(&self) -> impl Iterator<Item = Reading> + Clone + '_ {
        self.rows[self.next..self.len]
            .iter()
            .chain(&self.rows[..self.next])
            .copied()
    }

    /// Exact consumption between two retained observations, in deci-Wh.
    /// Missing endpoints and reversed intervals return None.
    pub fn usage(&self, first: i64, last: i64) -> Option<u32> {
        if first > last {
            return None;
        }
        let at = |utc| self.readings().find(|r| r.utc == utc).map(|r| r.import_dwh);
        Some(at(last)? - at(first)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_advances_preserve_the_full_history() {
        assert_eq!(Meter::<0>::new("a", 0, 0).unwrap_err(), Error::ZeroCapacity);
        assert_eq!(
            Meter::<1>::new(" ", 0, 0).unwrap_err(),
            Error::EmptyIdentity
        );
        let mut m = Meter::<2>::new("a", -5, u32::MAX - 10).unwrap();
        m.advance(5, 10).unwrap();
        let saved = m.clone();
        for (utc, delta, err) in [
            (5, 0, Error::TimeOrder),
            (-10, 0, Error::TimeOrder),
            (10, 1, Error::RegisterOverflow),
        ] {
            assert_eq!(m.advance(utc, delta), Err(err));
            assert!(m.readings().eq(saved.readings()));
        }
        assert_eq!(m.usage(-5, 5), Some(10));
    }

    #[test]
    fn eviction_keeps_order_and_only_exact_endpoints() {
        let mut m = Meter::<3>::new("a", 0, 1).unwrap();
        for t in 1..=8 {
            m.advance(t, 2).unwrap();
        }
        assert!(m.readings().map(|r| r.utc).eq([6, 7, 8]));
        assert_eq!(m.usage(5, 8), None);
        assert_eq!(m.usage(7, 6), None);
        assert_eq!(m.usage(6, 8), Some(4));
        assert_eq!(m.usage(8, 8), Some(0));
        let mut singleton = Meter::<1>::new("a", 0, 1).unwrap();
        let reading = singleton.advance(1, 0).unwrap();
        assert!(singleton.readings().eq([reading]));
        assert_eq!(singleton.usage(0, 1), None);
    }
}
