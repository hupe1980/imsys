//! The expanded schedule against metering's `register_for`, minute by minute
//! over a year, and the Berlin calendar's edges written out by hand.
#![cfg(feature = "zaehlzeit")]

use smgw_cls::fnn::tariff::{TariffLevel, TariffSchedule};
use smgw_cls::fnn::zaehlzeit::metering::{
    billing::zaehlzeit::{DayGroup, HT, NT, Quarter, ST, ZaehlzeitFenster, Zaehlzeitdefinition},
    jiff::{Timestamp, civil::date},
    time::holiday::Bundesland,
};
use smgw_cls::fnn::zaehlzeit::{ExpandError, tariff_windows};

type Result = std::result::Result<(), Box<dyn std::error::Error>>;

fn utc(text: &str) -> i64 {
    text.parse::<Timestamp>().unwrap().as_second()
}

fn level(register: &str) -> TariffLevel {
    match register {
        HT => TariffLevel::High,
        NT => TariffLevel::Low,
        ST => TariffLevel::Standard,
        other => panic!("unexpected register {other}"),
    }
}

/// Module 3 with a weekday-only HT band and Berlin's holidays: every rule of
/// `register_for` takes part (months, day groups, holidays, a band across
/// midnight, first match, fallback).
fn definition() -> Zaehlzeitdefinition {
    let q14 = Quarter::Q1.month_mask() | Quarter::Q4.month_mask();
    let mut windows = vec![
        ZaehlzeitFenster::new(HT, 17 * 60, 20 * 60)
            .unwrap()
            .on_days(DayGroup::Weekdays)
            .in_months(q14)
            .unwrap(),
    ];
    for nt in ZaehlzeitFenster::spanning(NT, 22 * 60, 5 * 60).unwrap() {
        windows.push(nt.in_months(q14).unwrap());
    }
    Zaehlzeitdefinition::new("NB-14A-3", date(2025, 12, 31), windows, Some(ST.into()))
        .in_land(Bundesland::Be)
}

#[test]
fn every_minute_of_2026_matches_register_for() -> Result {
    let definition = definition();
    let (start, end) = (utc("2026-01-01T00:00Z"), utc("2027-01-01T00:00Z"));
    let windows = tariff_windows(&definition, start, end)?;
    let schedule = TariffSchedule::new(&windows)?;
    for minute in (start..end).step_by(60) {
        let expected = level(
            definition
                .register_for(Timestamp::from_second(minute)?)
                .unwrap(),
        );
        for second in [minute, minute + 59] {
            assert_eq!(
                schedule.active_at(second).map(|w| w.level),
                Some(expected),
                "at {second}"
            );
        }
    }
    assert_eq!(schedule.active_at(end), None);
    // Each window is maximal: neighbours differ.
    assert!(
        windows
            .windows(2)
            .all(|pair| pair[0].level != pair[1].level)
    );
    Ok(())
}

#[test]
fn holidays_drop_the_weekday_band() -> Result {
    let windows = tariff_windows(
        &definition(),
        utc("2026-01-01T00:00Z"),
        utc("2026-01-03T00:00Z"),
    )?;
    let schedule = TariffSchedule::new(&windows)?;
    let at = |text| schedule.active_at(utc(text)).unwrap().level;
    // Neujahr is a Thursday; 18:00 Berlin is 17:00Z.
    assert_eq!(at("2026-01-01T17:00Z"), TariffLevel::Standard);
    assert_eq!(at("2026-01-02T16:00Z"), TariffLevel::High);
    assert_eq!(at("2026-01-02T15:59Z"), TariffLevel::Standard);
    assert_eq!(at("2026-01-02T19:00Z"), TariffLevel::Standard);
    Ok(())
}

#[test]
fn daylight_saving_days_follow_the_berlin_wall_clock() -> Result {
    // NT 02:00–03:00 Berlin on every day, ST otherwise.
    let night = Zaehlzeitdefinition::new(
        "NB-DST",
        date(2026, 1, 1),
        vec![ZaehlzeitFenster::new(NT, 2 * 60, 3 * 60)?],
        Some(ST.into()),
    );
    let low = |from, to| {
        tariff_windows(&night, utc(from), utc(to)).map(|windows| {
            windows
                .into_iter()
                .filter(|w| w.level == TariffLevel::Low)
                .map(|w| (w.start_utc, w.end_utc))
                .collect::<Vec<_>>()
        })
    };
    // Spring: 02:00–03:00 does not exist on March 29, so that day has no NT.
    assert_eq!(
        low("2026-03-28T00:00Z", "2026-03-31T00:00Z")?,
        [
            (utc("2026-03-28T01:00Z"), utc("2026-03-28T02:00Z")),
            (utc("2026-03-30T00:00Z"), utc("2026-03-30T01:00Z")),
        ]
    );
    // Autumn: 02:00–03:00 occurs twice on October 25, once in CEST and once in
    // CET, and both hours are NT.
    assert_eq!(
        low("2026-10-24T00:00Z", "2026-10-27T00:00Z")?,
        [
            (utc("2026-10-24T00:00Z"), utc("2026-10-24T01:00Z")),
            (utc("2026-10-25T00:00Z"), utc("2026-10-25T02:00Z")),
            (utc("2026-10-26T01:00Z"), utc("2026-10-26T02:00Z")),
        ]
    );
    Ok(())
}

#[test]
fn gaps_foreign_registers_and_bad_spans_are_refused() -> Result {
    let day = utc("2026-01-05T00:00Z");
    // Valid from January 1 Berlin, which begins at 23:00Z the day before.
    let modul_3 = Zaehlzeitdefinition::modul_3(
        "NB-1",
        date(2026, 1, 1),
        (17 * 60, 20 * 60),
        (0, 6 * 60),
        &[Quarter::Q1],
    )?;
    let new_year = utc("2025-12-31T23:00Z");
    assert_eq!(
        tariff_windows(&modul_3, new_year - 60, new_year + 60),
        Err(ExpandError::Uncovered { utc: new_year - 60 })
    );
    assert!(tariff_windows(&modul_3, new_year, new_year + 60).is_ok());

    let no_fallback = Zaehlzeitdefinition::new(
        "NB-2",
        date(2026, 1, 1),
        vec![ZaehlzeitFenster::new(HT, 0, 60)?],
        None,
    );
    assert_eq!(
        tariff_windows(&no_fallback, day, day + 86_400),
        Err(ExpandError::Uncovered { utc: day })
    );

    let zweitarif = Zaehlzeitdefinition::new(
        "NB-3",
        date(2026, 1, 1),
        vec![ZaehlzeitFenster::new("T1", 0, 24 * 60)?],
        None,
    );
    assert_eq!(
        tariff_windows(&zweitarif, day, day + 60),
        Err(ExpandError::Register {
            utc: day,
            register: "T1".into()
        })
    );

    for (start, end) in [
        (day, day),
        (day + 60, day),
        (day + 1, day + 61),
        (day, day + 371 * 86_400),
        (i64::MIN, i64::MAX),
    ] {
        assert_eq!(tariff_windows(&modul_3, start, end), Err(ExpandError::Span));
    }
    Ok(())
}
