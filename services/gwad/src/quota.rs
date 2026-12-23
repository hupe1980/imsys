//! Where a metering operator stands against the rollout quotas of § 45(1)
//! sentence 1 MsbG, as in force from 2027-01-01 (BGBl. 2026 I Nr. 426, Art. 4).
//!
//! The law counts metering locations (*Messstellen*). Which ones are due follows
//! from the operator's own contracts and prices, so the operator brings that
//! list; the desk knows which have a gateway and a control path. It stores
//! nothing of the list.
use crate::{Result, store::Store};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use sqlx::Row;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    io::{self, Read, Write},
    path::Path,
};
use time::{Date, OffsetDateTime, format_description::well_known::Iso8601};

const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// A calendar day, `YYYY-MM-DD`.
pub fn day(text: &str) -> Result<Date> {
    Date::parse(text, &Iso8601::DATE)
        .ok()
        .filter(|day| day.to_string() == text)
        .ok_or_else(|| format!("expected a day as YYYY-MM-DD, not {text:?}").into())
}

fn read_day<'de, D: Deserializer<'de>>(input: D) -> std::result::Result<Date, D::Error> {
    day(&String::deserialize(input)?).map_err(D::Error::custom)
}

/// The metering locations that must be equipped.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Portfolio {
    locations: Vec<Location>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    metering_point: String,
    /// The day from which it must be equipped.
    #[serde(deserialize_with = "read_day")]
    due_since: Date,
    plant: Option<Plant>,
    annual_kwh: Option<u64>,
    /// A § 14a agreement covers a device here.
    #[serde(default)]
    controllable: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plant {
    watts: u64,
    #[serde(deserialize_with = "read_day")]
    commissioned: Date,
}

/// The numbers of § 45(1) sentence 1.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    /// No. 1: plants above 100 kW.
    LargePlants,
    /// No. 2: the other plants.
    Plants,
    /// No. 3: consumers above 100,000 kWh a year.
    LargeConsumers,
    /// No. 4: the other consumers and § 14a devices.
    Consumers,
}

impl Location {
    /// A house that consumes and generates counts on both sides.
    fn is(&self, group: Group) -> bool {
        let large = self.annual_kwh.is_some_and(|kwh| kwh > 100_000);
        match group {
            Group::LargePlants => self.plant.as_ref().is_some_and(|p| p.watts > 100_000),
            Group::Plants => self.plant.as_ref().is_some_and(|p| p.watts <= 100_000),
            Group::LargeConsumers => large,
            Group::Consumers => !large && (self.annual_kwh.is_some() || self.controllable),
        }
    }
}

/// Which locations of its group a quota counts.
#[derive(Clone, Copy)]
enum Cohort {
    All,
    /// Newly due between two days, both included.
    Due(&'static str, &'static str),
    /// With a plant commissioned between two days, both included.
    Commissioned(&'static str, &'static str),
}

struct Rule {
    number: &'static str,
    group: Group,
    percent: u64,
    deadline: &'static str,
    cohort: Cohort,
    /// Counts installed watts, not locations (no. 2 a, at the operator's choice).
    by_power: bool,
}

const fn rule(
    number: &'static str,
    group: Group,
    percent: u64,
    deadline: &'static str,
    cohort: Cohort,
) -> Rule {
    Rule {
        number,
        group,
        percent,
        deadline,
        cohort,
        by_power: false,
    }
}

const ALWAYS: &str = "0001-01-01";

/// § 45(1) sentence 1 MsbG, in its order. No. 2 a and no. 2 b have two parts.
const RULES: [Rule; 17] = {
    use Cohort::{All, Commissioned, Due};
    use Group::{Consumers, LargeConsumers, LargePlants, Plants};
    [
        rule(
            "1a",
            LargePlants,
            90,
            "2028-12-31",
            Due("2027-10-01", "2028-09-30"),
        ),
        rule(
            "1b",
            LargePlants,
            90,
            "2030-12-31",
            Due("2028-10-01", "2030-09-30"),
        ),
        rule("1c", LargePlants, 90, "2032-12-31", All),
        rule(
            "2a",
            Plants,
            90,
            "2026-12-31",
            Due("2025-02-25", "2026-09-30"),
        ),
        Rule {
            by_power: true,
            ..rule(
                "2a",
                Plants,
                90,
                "2026-12-31",
                Commissioned("2025-02-25", "2026-09-30"),
            )
        },
        rule(
            "2b",
            Plants,
            90,
            "2028-12-31",
            Due("2026-10-01", "2028-09-30"),
        ),
        rule(
            "2b",
            Plants,
            50,
            "2028-12-31",
            Commissioned("2018-01-01", "2025-02-25"),
        ),
        rule(
            "2c",
            Plants,
            90,
            "2030-12-31",
            Due("2028-10-01", "2030-09-30"),
        ),
        rule("2d", Plants, 90, "2032-12-31", All),
        rule(
            "3a",
            LargeConsumers,
            90,
            "2028-12-31",
            Due(ALWAYS, "2028-12-31"),
        ),
        rule(
            "3b",
            LargeConsumers,
            90,
            "2030-12-31",
            Due(ALWAYS, "2030-12-31"),
        ),
        rule("3c", LargeConsumers, 90, "2032-12-31", All),
        rule("4a", Consumers, 20, "2025-12-31", All),
        rule(
            "4b",
            Consumers,
            90,
            "2026-12-31",
            Due("2025-02-25", "2026-12-31"),
        ),
        rule(
            "4c",
            Consumers,
            90,
            "2028-12-31",
            Due("2027-01-01", "2028-12-31"),
        ),
        rule(
            "4d",
            Consumers,
            90,
            "2030-12-31",
            Due("2029-01-01", "2030-12-31"),
        ),
        rule("4e", Consumers, 90, "2032-12-31", All),
    ]
};

/// What the desk knows about a location with an active gateway.
#[derive(Clone, Copy)]
struct Equipment {
    control_path: bool,
    zero_feed_in: bool,
}

/// One quota and where the operator stands.
#[derive(Debug, Serialize)]
struct Standing {
    /// Number and letter in § 45(1) sentence 1 MsbG.
    rule: &'static str,
    /// `locations` or `watts`.
    unit: &'static str,
    required_percent: u64,
    deadline: &'static str,
    due: u64,
    equipped: u64,
    /// How much is missing to the quota.
    to_quota: u64,
    /// `met`, `open` before the deadline, `missed` after it, `none-due`.
    status: &'static str,
    /// The locations not equipped yet.
    missing: Vec<String>,
}

/// § 29(1) MsbG: plants and § 14a devices also need a control device, except a
/// plant that feeds nothing in (§ 29(5)).
fn equipped(location: &Location, group: Group, gateway: Option<&Equipment>) -> bool {
    let Some(gateway) = gateway else {
        return false;
    };
    let needs_control = match group {
        Group::LargePlants | Group::Plants => !gateway.zero_feed_in,
        Group::LargeConsumers | Group::Consumers => location.controllable,
    };
    gateway.control_path || !needs_control
}

fn standings(
    locations: &[Location],
    gateways: &BTreeMap<String, Equipment>,
    today: Date,
) -> Result<Vec<Standing>> {
    RULES
        .iter()
        .map(|rule| {
            let between = |at: Date, from: &str, to: &str| -> Result<bool> {
                Ok((day(from)?..=day(to)?).contains(&at))
            };
            let (mut due, mut done, mut missing) = (0, 0, Vec::new());
            for location in locations.iter().filter(|l| l.is(rule.group)) {
                let counts = match (rule.cohort, &location.plant) {
                    (Cohort::All, _) => true,
                    (Cohort::Due(from, to), _) => between(location.due_since, from, to)?,
                    (Cohort::Commissioned(from, to), Some(plant)) => {
                        between(plant.commissioned, from, to)?
                    }
                    (Cohort::Commissioned(..), None) => false,
                };
                if !counts {
                    continue;
                }
                let weight = match &location.plant {
                    Some(plant) if rule.by_power => plant.watts,
                    _ => 1,
                };
                due += weight;
                if equipped(location, rule.group, gateways.get(&location.metering_point)) {
                    done += weight;
                } else {
                    missing.push(location.metering_point.clone());
                }
            }
            let needed = (due * rule.percent).div_ceil(100);
            Ok(Standing {
                rule: rule.number,
                unit: if rule.by_power { "watts" } else { "locations" },
                required_percent: rule.percent,
                deadline: rule.deadline,
                due,
                equipped: done,
                to_quota: needed.saturating_sub(done),
                status: if due == 0 {
                    "none-due"
                } else if done >= needed {
                    "met"
                } else if today > day(rule.deadline)? {
                    "missed"
                } else {
                    "open"
                },
                missing,
            })
        })
        .collect()
}

fn read(path: &Path) -> Result<Portfolio> {
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_BYTES {
        return Err("a portfolio is at most 64 MiB; split it by network area".into());
    }
    let portfolio: Portfolio = serde_json::from_slice(&data)?;
    let mut seen = BTreeSet::new();
    for location in &portfolio.locations {
        let point = &location.metering_point;
        if !seen.insert(point) {
            return Err(format!("{point:?} is listed twice").into());
        }
        if location.plant.is_none() && location.annual_kwh.is_none() && !location.controllable {
            return Err(
                format!("{point:?} needs a plant, annual_kwh or controllable to be due").into(),
            );
        }
        // Sums of watts stay far from overflow.
        if location
            .plant
            .as_ref()
            .is_some_and(|p| p.watts > 10_000_000_000)
        {
            return Err(format!("{point:?} names an implausible plant power").into());
        }
    }
    Ok(portfolio)
}

pub async fn command(path: &Path, rest: &[OsString]) -> Result<()> {
    let json = match rest {
        [] => false,
        [flag] if flag == "--json" => true,
        _ => return Err("usage: gwad quota PORTFOLIO [--json]".into()),
    };
    let portfolio = read(path)?;
    let points: Vec<&str> = portfolio
        .locations
        .iter()
        .map(|l| l.metering_point.as_str())
        .collect();
    let gateways = Store::open().await?.equipment(&points).await?;
    let today = OffsetDateTime::now_utc().date();
    let standings = standings(&portfolio.locations, &gateways, today)?;
    let mut out = io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &standings)?;
        writeln!(out)?;
        return Ok(());
    }
    writeln!(
        out,
        "{:<5} {:>8} {:<10} {:>12} {:>12} {:>9}  {:<8} missing",
        "§ 45", "required", "by", "due", "equipped", "share", "status"
    )?;
    for s in &standings {
        // Tenths of a percent, rounded down so that a missed quota never reads as met.
        let share = match (s.equipped * 1000).checked_div(s.due) {
            Some(tenths) => format!("{}.{} %", tenths / 10, tenths % 10),
            None => "-".into(),
        };
        let unit = if s.unit == "watts" { " W" } else { "" };
        writeln!(
            out,
            "{:<5} {:>6} % {:<10} {:>12} {:>12} {:>9}  {:<8} {}",
            s.rule,
            s.required_percent,
            s.deadline,
            format!("{}{unit}", s.due),
            format!("{}{unit}", s.equipped),
            share,
            s.status,
            s.missing.len()
        )?;
    }
    writeln!(out, "--json lists the missing metering locations.")?;
    Ok(())
}

impl Store {
    /// Which of these metering points have an active gateway, and how they are controlled.
    async fn equipment(&mut self, points: &[&str]) -> Result<BTreeMap<String, Equipment>> {
        sqlx::query(
            "SELECT i.metering_point,i.control_path IS NOT NULL AS control_path,
                    i.zero_feed_in_since IS NOT NULL AS zero_feed_in
             FROM gwad.installations i JOIN gwad.gateways g ON g.id=i.gateway_id
             JOIN gwad.gateway_revisions r ON (r.gateway_id,r.revision)=(g.id,g.current_revision)
             WHERE r.active AND i.metering_point=ANY($1)",
        )
        .bind(points)
        .fetch_all(self.connection())
        .await?
        .into_iter()
        .map(|row| {
            Ok((
                row.try_get("metering_point")?,
                Equipment {
                    control_path: row.try_get("control_path")?,
                    zero_feed_in: row.try_get("zero_feed_in")?,
                },
            ))
        })
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(point: &str, due: &str) -> Location {
        Location {
            metering_point: point.into(),
            due_since: day(due).unwrap(),
            plant: None,
            annual_kwh: None,
            controllable: false,
        }
    }

    fn plant(point: &str, due: &str, watts: u64, commissioned: &str) -> Location {
        Location {
            plant: Some(Plant {
                watts,
                commissioned: day(commissioned).unwrap(),
            }),
            ..location(point, due)
        }
    }

    fn known(points: &[(&str, bool, bool)]) -> BTreeMap<String, Equipment> {
        points
            .iter()
            .map(|(point, control_path, zero_feed_in)| {
                let equipment = Equipment {
                    control_path: *control_path,
                    zero_feed_in: *zero_feed_in,
                };
                ((*point).to_owned(), equipment)
            })
            .collect()
    }

    fn find<'a>(all: &'a [Standing], rule: &str, percent: u64, unit: &str) -> &'a Standing {
        all.iter()
            .find(|s| (s.rule, s.required_percent, s.unit) == (rule, percent, unit))
            .unwrap()
    }

    #[test]
    fn cohorts_include_both_of_their_days() {
        let list = [
            plant("first", "2025-02-25", 5_000, "2025-02-25"),
            plant("last", "2026-09-30", 20_000, "2026-09-30"),
            plant("before", "2025-02-24", 9_000, "2017-12-31"),
            plant("after", "2026-10-01", 9_000, "2026-10-01"),
            plant("large", "2025-06-01", 100_001, "2025-06-01"),
        ];
        let gateways = known(&[("last", true, false)]);
        let all = standings(&list, &gateways, day("2026-12-31").unwrap()).unwrap();
        let count = find(&all, "2a", 90, "locations");
        assert_eq!((count.due, count.equipped, count.to_quota), (2, 1, 1));
        assert_eq!(count.missing, ["first"]);
        assert_eq!(count.status, "open");
        let power = find(&all, "2a", 90, "watts");
        assert_eq!(
            (power.due, power.equipped, power.to_quota),
            (25_000, 20_000, 2_500)
        );
        // 2025-02-25 belongs to both the old cohort and the new one.
        let old = find(&all, "2b", 50, "locations");
        assert_eq!(
            (old.due, old.missing.as_slice()),
            (1, &["first".to_owned()][..])
        );
        assert_eq!(find(&all, "2b", 90, "locations").due, 1);
        assert_eq!(find(&all, "1c", 90, "locations").due, 1);
        assert_eq!(find(&all, "3c", 90, "locations").status, "none-due");
        let late = standings(&list, &gateways, day("2027-01-01").unwrap()).unwrap();
        assert_eq!(find(&late, "2a", 90, "locations").status, "missed");
    }

    #[test]
    fn plants_and_14a_devices_need_a_control_device() {
        let consumer = |point, controllable| Location {
            annual_kwh: Some(8_000),
            controllable,
            ..location(point, "2025-03-01")
        };
        let list = [
            plant("bare", "2027-01-01", 9_000, "2026-11-01"),
            plant("zero", "2027-01-01", 9_000, "2026-11-01"),
            plant("box", "2027-01-01", 9_000, "2026-11-01"),
            consumer("heat-pump", true),
            consumer("household", false),
        ];
        let gateways = known(&[
            ("bare", false, false),
            ("zero", false, true),
            ("box", true, false),
            ("heat-pump", false, false),
            ("household", false, false),
        ]);
        let all = standings(&list, &gateways, day("2027-01-01").unwrap()).unwrap();
        assert_eq!(find(&all, "2d", 90, "locations").missing, ["bare"]);
        assert_eq!(find(&all, "4e", 90, "locations").missing, ["heat-pump"]);
        // 20 % of two locations is one.
        let early = find(&all, "4a", 20, "locations");
        assert_eq!((early.to_quota, early.status), (0, "met"));
    }

    #[test]
    fn a_large_portfolio_is_counted_at_once() {
        let list: Vec<_> = (0..10_000)
            .map(|n| plant(&format!("DE{n:031}"), "2027-05-01", 9_000, "2020-05-01"))
            .collect();
        let started = std::time::Instant::now();
        let all = standings(&list, &BTreeMap::new(), day("2027-06-01").unwrap()).unwrap();
        assert_eq!(find(&all, "2d", 90, "locations").to_quota, 9_000);
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn only_calendar_days_are_days() {
        assert!(day("2027-02-28").is_ok());
        for bad in ["2027-02-29", "2027-2-1", "20270201", "2027-W05-1", ""] {
            assert!(day(bad).is_err(), "{bad}");
        }
    }
}
