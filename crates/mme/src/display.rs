//! Historical import consumption on a free-running, whole-day meter clock.
use core::ops::RangeInclusive;

/// The four display periods in the May 2018 FNN Basiszähler profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayPeriod {
    Day,
    Week,
    Month,
    Year,
}

impl DisplayPeriod {
    /// Number of powered 24-hour intervals in one value.
    pub const fn days(self) -> u16 {
        match self {
            Self::Day => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Year => 365,
        }
    }

    /// Number of historical values exposed by this display.
    pub const fn depth(self) -> u16 {
        match self {
            Self::Day => 730,
            Self::Week => 104,
            Self::Month => 24,
            Self::Year => 2,
        }
    }

    /// Endpoints of the cumulative registers to subtract. Age 1 is the most
    /// recent complete period. The display refreshes once per powered day
    /// after commissioning. Returns None for an unavailable period or invalid age.
    pub fn window(self, opening: i64, current: i64, age: u16) -> Option<RangeInclusive<i64>> {
        if !(1..=self.depth()).contains(&age) || current < opening {
            return None;
        }
        let elapsed = i128::from(current) - i128::from(opening);
        let day = elapsed / 86_400;
        let first = day - i128::from(age) * i128::from(self.days());
        if first < 0 {
            return None;
        }
        let start = i128::from(opening) + first * 86_400;
        let end = start + i128::from(self.days()) * 86_400;
        // Both endpoints lie within opening..=current.
        Some(start as i64..=end as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::DisplayPeriod::*;
    #[test]
    fn windows_refresh_daily_from_commissioning() {
        let origin = -517;
        let d = 86_400;
        assert_eq!(Week.window(origin, origin + 7 * d - 1, 1), None);
        assert_eq!(
            Week.window(origin, origin + 8 * d + 60, 1),
            Some(origin + d..=origin + 8 * d)
        );
        for period in [Day, Week, Month, Year] {
            assert!(period.window(0, 730 * d, period.depth()).is_some());
            assert_eq!(period.window(0, 731 * d, period.depth() + 1), None);
            assert_eq!(period.window(0, 731 * d, 0), None);
        }
        assert_eq!(Year.window(0, 730 * d - 1, 2), None);
        assert_eq!(Year.window(0, 731 * d, 2), Some(d..=366 * d));
        assert_eq!(Day.window(i64::MAX, i64::MIN, 1), None);
        assert!(Year.window(i64::MIN, i64::MAX, 2).is_some());
    }
}
