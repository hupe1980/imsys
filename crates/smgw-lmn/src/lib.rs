#![no_std]
#![forbid(unsafe_code)]
#![doc = include_str!("../README.md")]

pub mod dlms;
#[cfg(feature = "mbus")]
pub mod mbus;
#[cfg(feature = "sml")]
pub mod sml;

#[cfg(any(feature = "loopback-client", feature = "loopback-meter"))]
pub mod simulator;

/// Counts for one fully committed import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub inserted: usize,
    pub duplicates: usize,
}

/// The slot a pushed reading fills, timed by the gateway's trusted clock.
///
/// Push meters have no calendar clock. The host assigns the first reading it
/// receives at or after a registration instant to that instant's slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// Registration instant on the destination's grid.
    pub reference_utc: i64,
    /// Gateway reception time of the telegram.
    pub received_utc: i64,
}

impl Slot {
    /// `true` when `reference ≤ received < reference + period`.
    pub fn contains_reception(self, period_seconds: i64) -> bool {
        let offset = i128::from(self.received_utc) - i128::from(self.reference_utc);
        (0..i128::from(period_seconds)).contains(&offset)
    }
}

#[cfg(test)]
mod tests {
    use super::Slot;

    #[test]
    fn a_slot_owns_receptions_from_its_instant_until_the_next() {
        let slot = |received_utc| Slot {
            reference_utc: 900,
            received_utc,
        };
        assert!(!slot(899).contains_reception(900));
        assert!(slot(900).contains_reception(900));
        assert!(slot(1799).contains_reception(900));
        assert!(!slot(1800).contains_reception(900));
        let extreme = Slot {
            reference_utc: i64::MAX,
            received_utc: i64::MIN,
        };
        assert!(!extreme.contains_reception(900));
    }
}
