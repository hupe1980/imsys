//! A § 14a power limit and the evidence a gateway's system log gives for it.
//!
//! The BSI's implementation note *Steuerung mit Nachweisführung im SMGW*
//! (2025-09-16) makes the gateway log what it sent to a controllable device
//! (`BSI.12020.0`) and what the device answered (`BSI.12021.0` confirmed,
//! `BSI.12021.1` refused). [`evidence`] reads those entries. A confirmation says
//! that the device accepted the limit, not that its power fell.

use crate::{invalid, state::LogEntry};
use std::{fmt, io, str::FromStr};

/// Vendor of the evidence events.
pub const VENDOR: &str = "BSI";
/// The gateway sent a limit to a device.
pub const SENT: u32 = 12_020;
/// The device answered: sub-event 0 confirmed, 1 refused.
pub const ANSWERED: u32 = 12_021;
/// Highest limit accepted, 100 MW: beyond any connection a gateway controls.
pub const MAX_WATTS: u32 = 100_000_000;

/// Which way the power flows, seen from the household.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Power drawn from the grid (§ 14a EnWG).
    Consumption,
    /// Power fed into the grid (§ 9 EEG).
    Production,
}

impl Direction {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Direction::Consumption => "consumption",
            Direction::Production => "production",
        }
    }
}

impl fmt::Display for Direction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Direction {
    type Err = io::Error;

    fn from_str(text: &str) -> io::Result<Self> {
        match text {
            "consumption" => Ok(Direction::Consumption),
            "production" => Ok(Direction::Production),
            _ => Err(invalid("direction is consumption or production")),
        }
    }
}

/// The most power a device may use, and for how long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cap {
    /// Whole watts.
    pub watts: u32,
    /// 60 to 86,400 seconds, in whole minutes.
    pub seconds: u32,
}

/// A limit for one site in one direction. Without a cap it lifts the limit in force.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    /// The direction it holds for.
    pub direction: Direction,
    /// `None` lifts the limit.
    pub cap: Option<Cap>,
}

impl Limit {
    /// Check the bounds. Power and duration come together or not at all.
    pub fn new(direction: Direction, watts: Option<u32>, seconds: Option<u32>) -> io::Result<Self> {
        let cap = match (watts, seconds) {
            (None, None) => None,
            (Some(watts), Some(seconds)) => {
                if watts > MAX_WATTS {
                    return Err(invalid("a limit is at most 100000000 watts"));
                }
                if !(60..=86_400).contains(&seconds) || !seconds.is_multiple_of(60) {
                    return Err(invalid(
                        "a limit lasts 60 to 86400 seconds, in whole minutes",
                    ));
                }
                Some(Cap { watts, seconds })
            }
            _ => {
                return Err(invalid(
                    "a limit names a power and a duration; lifting one names neither",
                ));
            }
        };
        Ok(Self { direction, cap })
    }

    /// The power as the gateway logs it: production is negative.
    pub fn logged_watts(&self) -> Option<i64> {
        self.cap.map(|cap| match self.direction {
            Direction::Consumption => i64::from(cap.watts),
            Direction::Production => -i64::from(cap.watts),
        })
    }
}

/// One log entry the evidence rests on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The entry's number in the system log.
    pub record: u64,
    /// Its time, as the gateway wrote it.
    pub at: String,
}

impl From<&LogEntry> for Mark {
    fn from(entry: &LogEntry) -> Self {
        Self {
            record: entry.record,
            at: entry.timestamp.clone(),
        }
    }
}

/// What a device answered to a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Confirmed(Mark),
    Refused(Mark),
}

/// What the log says about one limit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Evidence {
    /// The gateway sent the limit to its first device.
    pub sent: Option<Mark>,
    /// The first refusal, or the last confirmation once every device confirmed.
    pub verdict: Option<Verdict>,
}

/// Read the evidence for `limit` from the entries logged since it was ordered.
///
/// The entries carry no order number, so the caller must leave out everything
/// logged before the order. An answer counts for the device it names, after the
/// limit was sent to it, and a confirmation only with the ordered power.
pub fn evidence(limit: &Limit, entries: &[LogEntry]) -> Evidence {
    let is = |entry: &LogEntry, event| entry.vendor == VENDOR && entry.event == event;
    let power = |entry: &LogEntry| -> Option<Option<i64>> {
        entry
            .arguments
            .get(1)
            .map(|watts| watts.parse().ok())
            .map_or(Some(None), |watts| watts.map(Some))
    };
    let ordered = Some(limit.logged_watts());
    let mut found = Evidence::default();
    let mut confirmed: Option<Mark> = None;
    let mut open = false;
    for sent in entries
        .iter()
        .filter(|e| is(e, SENT) && e.sub_event == 0 && power(e) == ordered)
    {
        found.sent.get_or_insert_with(|| sent.into());
        let device = sent.arguments.first();
        let answer = entries.iter().find(|e| {
            is(e, ANSWERED)
                && e.record > sent.record
                && e.arguments.first() == device
                && (e.sub_event == 1 || (e.sub_event == 0 && power(e) == ordered))
        });
        match answer {
            Some(e) if e.sub_event == 1 => {
                found.verdict = Some(Verdict::Refused(e.into()));
                return found;
            }
            Some(e) => {
                if confirmed.as_ref().is_none_or(|last| last.record < e.record) {
                    confirmed = Some(e.into());
                }
            }
            None => open = true,
        }
    }
    if !open {
        found.verdict = confirmed.map(Verdict::Confirmed);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(record: u64, event: u32, sub_event: u32, arguments: &[&str]) -> LogEntry {
        LogEntry {
            timestamp: format!("2026-12-23T10:00:{record:02}Z"),
            record,
            version: 1,
            vendor: VENDOR.into(),
            event,
            sub_event,
            repetitions: None,
            arguments: arguments.iter().map(ToString::to_string).collect(),
        }
    }

    fn limit(direction: Direction, watts: u32) -> Limit {
        Limit::new(direction, Some(watts), Some(900)).unwrap()
    }

    #[test]
    fn a_limit_keeps_its_bounds() {
        let new = |w, s| Limit::new(Direction::Consumption, w, s);
        assert!(new(Some(0), Some(60)).is_ok());
        assert!(new(Some(MAX_WATTS), Some(86_400)).is_ok());
        assert!(new(None, None).unwrap().cap.is_none());
        for (watts, seconds) in [
            (Some(MAX_WATTS + 1), Some(60)),
            (Some(1), Some(0)),
            (Some(1), Some(59)),
            (Some(1), Some(90)),
            (Some(1), Some(86_460)),
            (Some(1), None),
            (None, Some(60)),
        ] {
            assert!(new(watts, seconds).is_err(), "{watts:?} {seconds:?}");
        }
    }

    #[test]
    fn only_the_orders_own_answer_is_evidence() {
        let order = limit(Direction::Consumption, 4200);
        let sent = entry(5, SENT, 0, &["ship-1", "4200"]);
        let mark = |e: &LogEntry| Mark::from(e);

        // Nothing logged, then sent without an answer.
        assert_eq!(evidence(&order, &[]), Evidence::default());
        let open = evidence(&order, std::slice::from_ref(&sent));
        assert_eq!((open.sent, open.verdict), (Some(mark(&sent)), None));

        // Before the send, of another power, of another device, of another vendor.
        let mut foreign = entry(9, ANSWERED, 0, &["ship-1", "4200"]);
        foreign.vendor = "TST".into();
        let noise = [
            entry(4, ANSWERED, 0, &["ship-1", "4200"]),
            sent.clone(),
            entry(6, ANSWERED, 0, &["ship-1", "4300"]),
            entry(7, ANSWERED, 0, &["ship-1", "-4200"]),
            entry(8, ANSWERED, 0, &["ship-2", "4200"]),
            entry(8, ANSWERED, 0, &["ship-1", "many"]),
            entry(8, ANSWERED, 0, &["ship-1"]),
            foreign,
        ];
        assert_eq!(evidence(&order, &noise).verdict, None);

        let confirmed = entry(10, ANSWERED, 0, &["ship-1", "4200"]);
        let found = evidence(
            &order,
            &[&noise[..], std::slice::from_ref(&confirmed)].concat(),
        );
        assert_eq!(found.verdict, Some(Verdict::Confirmed(mark(&confirmed))));

        let refused = entry(10, ANSWERED, 1, &["ship-1", "overridden"]);
        let found = evidence(&order, &[sent, refused.clone()]);
        assert_eq!(found.verdict, Some(Verdict::Refused(mark(&refused))));
    }

    #[test]
    fn every_device_must_confirm_and_production_is_negative() {
        let order = limit(Direction::Production, 3000);
        let mut log = vec![
            entry(1, SENT, 0, &["a", "-3000"]),
            entry(2, SENT, 0, &["b", "-3000"]),
            entry(3, ANSWERED, 0, &["a", "-3000"]),
        ];
        assert_eq!(evidence(&order, &log).verdict, None);
        log.push(entry(4, ANSWERED, 0, &["b", "-3000"]));
        let last = Mark::from(&log[3]);
        assert_eq!(
            evidence(&order, &log).verdict,
            Some(Verdict::Confirmed(last))
        );
        assert_eq!(
            evidence(&limit(Direction::Consumption, 3000), &log),
            Evidence::default()
        );

        // Lifting a limit logs no power.
        let lift = Limit::new(Direction::Production, None, None).unwrap();
        let log = [entry(5, SENT, 0, &["a"]), entry(6, ANSWERED, 0, &["a"])];
        assert!(matches!(
            evidence(&lift, &log).verdict,
            Some(Verdict::Confirmed(_))
        ));
    }
}
