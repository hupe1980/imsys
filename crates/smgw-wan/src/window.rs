use crate::{Record, invalid};
use std::io;

/// Three consecutive quarter-hour slots identified by their first UTC second.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct ProfileWindow(i64);

impl ProfileWindow {
    /// Construct a representable, quarter-hour-aligned window.
    pub fn new(first: i64) -> io::Result<Self> {
        // COSEM concrete years are 0 through 65534. The final two slots
        // must also fit before 65535-01-01 (the wildcard year).
        const FIRST: i64 = -62_167_219_200;
        const LAST: i64 = 2_005_917_606_900;
        if first % 900 != 0 || !(FIRST..=LAST).contains(&first) {
            return Err(invalid("expected three representable quarter-hour slots"));
        }
        Ok(Self(first))
    }

    /// The window whose first slot contains `utc`.
    pub fn containing(utc: i64) -> io::Result<Self> {
        Self::new(utc - utc.rem_euclid(900))
    }

    /// First scheduled UTC second.
    pub fn first(self) -> i64 {
        self.0
    }

    /// Check slot membership, capture order and unique measurement instants.
    pub fn validate(self, records: &[Record]) -> io::Result<()> {
        if records.len() > 3
            || records.iter().any(|r| {
                !(self.0..=self.0 + 1800).contains(&r.reference_utc) || r.reference_utc % 900 != 0
            })
            || records
                .windows(2)
                .any(|pair| pair[0].reference_utc >= pair[1].reference_utc)
            || records.iter().enumerate().any(|(i, r)| {
                records[..i]
                    .iter()
                    .any(|p| p.measured_utc == r.measured_utc)
            })
        {
            return Err(invalid("invalid or duplicate fixture profile slot"));
        }
        Ok(())
    }
}
