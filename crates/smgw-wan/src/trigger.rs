//! The WAN-API 2.0.0 operations that make a gateway deliver to its EMT.
//!
//! `FA.DoReqExportHistoricMeterReadings` asks a processing profile for a past
//! range (`POST …/methods/requestHistoricMeterReadings`, answered `202`), and
//! `FA.DoOnDemandDelivery` asks it for a reading now (`PUT …/objects/01005e31803b`,
//! answered `200`). Either way the values travel from the gateway to the EMT
//! named in the profile, never back to the administrator (TR-03109-1 v2.0 §2.2.3).
//! A refusal is a `cor:error` naming a vendor, an event and a sub-event.
//!
//! The WAN-API 2.0.0 has no operation for a § 14a power limit, so
//! [`Trigger::Limit`] travels as a lab profile between imsys and its simulator
//! ([`LAB_LIMIT_PATH`]). It claims no interoperability with a real gateway.

use crate::{
    ProfileWindow,
    control::{Direction, Limit},
    invalid,
};
use roxmltree::{Document, Node, ParsingOptions};
use std::{fmt, io};

/// Content type of every WAN-API COSEM XML body.
pub const MEDIA_TYPE: &str = crate::device_info::XML_MEDIA_TYPE;
/// Largest trigger or error body accepted before parsing.
pub const MAX_BYTES: usize = 8 * 1024;

const TAFB: &str = "urn:k461-dke-de:tafbase-1";
const ODR: &str = "urn:k461-dke-de:on_demand_delivery-1";
const COX: &str = "urn:k461-dke-de:extension-1";
const COR: &str = "urn:k461-dke-de:cor-3";
const LAB_LIMIT: &str = "urn:smgw:simulator:limit:1";
const ON_DEMAND_OBJECT: &str = "01005e31803b";

/// The lab gateway's one processing profile: TAF 7 on logical device `taf7-1`.
pub const LAB_DEVICE: &str = "taf7-1";
/// The lab profile's EMT communication profile, `01005e318011.emt-1.sm`.
pub const LAB_EMT: &str = "emt-1";

/// Where the lab profile puts a power limit.
pub const LAB_LIMIT_PATH: &str = "/smgw/lab/power-limit";

/// The lab gateway's processing profile.
pub fn lab_profile() -> Profile {
    Profile {
        taf: Taf::Taf7,
        device: LAB_DEVICE.to_owned(),
    }
}

/// A tariff use case that can deliver on request, with its WAN-API profile object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taf {
    Taf1,
    Taf2,
    Taf7,
    Taf8,
    Taf15,
}

impl Taf {
    /// The OBIS-coded object of the TAF's processing profile.
    pub fn object(self) -> &'static str {
        match self {
            Taf::Taf1 => "01005e318021",
            Taf::Taf2 => "01005e318022",
            Taf::Taf7 => "01005e318027",
            Taf::Taf8 => "01005e318028",
            Taf::Taf15 => "01005e31802f",
        }
    }

    fn from_object(object: &str) -> Option<Self> {
        [Taf::Taf1, Taf::Taf2, Taf::Taf7, Taf::Taf8, Taf::Taf15]
            .into_iter()
            .find(|t| t.object().eq_ignore_ascii_case(object))
    }

    /// The number used in the TR, for display.
    pub fn number(self) -> u8 {
        match self {
            Taf::Taf1 => 1,
            Taf::Taf2 => 2,
            Taf::Taf7 => 7,
            Taf::Taf8 => 8,
            Taf::Taf15 => 15,
        }
    }
}

/// A processing profile on the gateway: its TAF and logical device (`<id>.sm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub taf: Taf,
    pub device: String,
}

impl Profile {
    /// Validate a logical-device name: 1–64 of `A–Z a–z 0–9 _ -`.
    pub fn new(taf: Taf, device: &str) -> io::Result<Self> {
        logical_device(device)?;
        Ok(Self {
            taf,
            device: device.to_owned(),
        })
    }
}

fn logical_device(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid WAN-API logical device name",
        ));
    }
    Ok(())
}

/// A civil date, as `meter_reading_date` carries it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Date {
    pub year: i32,
    pub month: u8,
    pub day: u8,
}

/// An order that makes the gateway deliver to its EMT, or limit a device behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// Export a past range: `start` inclusive, `end` exclusive, UTC seconds.
    Historic {
        profile: Profile,
        start: i64,
        end: i64,
    },
    /// Deliver the reading of `date` now, to the EMT whose communication profile is
    /// `emt`. The order names the logical device; its TAF is the gateway's.
    OnDemand {
        device: String,
        emt: String,
        date: Date,
    },
    /// Limit the power of the site's controllable devices, from now on.
    Limit(Limit),
}

impl Trigger {
    /// Export one three-slot window.
    pub fn historic(profile: Profile, window: ProfileWindow) -> Self {
        Trigger::Historic {
            profile,
            start: window.first(),
            end: window.first() + 2700,
        }
    }

    /// Deliver the reading of the UTC day containing `utc` to `emt`.
    pub fn on_demand(device: &str, emt: &str, utc: i64) -> io::Result<Self> {
        logical_device(device)?;
        logical_device(emt)?;
        let (year, month, day, ..) = civil(utc);
        Ok(Trigger::OnDemand {
            device: device.to_owned(),
            emt: emt.to_owned(),
            date: Date { year, month, day },
        })
    }

    /// HTTP method of the operation.
    pub fn method(&self) -> &'static str {
        match self {
            Trigger::Historic { .. } => "POST",
            Trigger::OnDemand { .. } | Trigger::Limit(_) => "PUT",
        }
    }

    /// Request target of the operation.
    pub fn path(&self) -> String {
        match self {
            Trigger::Historic { profile, .. } => format!(
                "/smgw/cosem/ldevs/{}.sm/objects/{}/methods/requestHistoricMeterReadings",
                profile.device,
                profile.taf.object()
            ),
            Trigger::OnDemand { device, .. } => {
                format!("/smgw/cosem/ldevs/{device}.sm/objects/{ON_DEMAND_OBJECT}")
            }
            Trigger::Limit(_) => LAB_LIMIT_PATH.to_owned(),
        }
    }

    /// The status a gateway answers when it accepts the order.
    pub fn accepted_status(&self) -> u16 {
        match self {
            Trigger::Historic { .. } => 202,
            Trigger::OnDemand { .. } | Trigger::Limit(_) => 200,
        }
    }

    /// The request body in the published representation.
    pub fn body(&self) -> String {
        match self {
            Trigger::Historic {
                profile: p,
                start,
                end,
            } => format!(
                concat!(
                    r#"<?xml version="1.0" encoding="utf-8"?>"#,
                    r#"<tafb:requestHistoricMeterReadings_params class_id="32784" class_version="1" id="{obj}.{dev}.sm" xmlns:tafb="{TAFB}" xmlns:cox="{COX}">"#,
                    "<tafb:start_date>{start}</tafb:start_date><tafb:end_date>{end}</tafb:end_date>",
                    "</tafb:requestHistoricMeterReadings_params>"
                ),
                obj = p.taf.object(),
                dev = p.device,
                TAFB = TAFB,
                COX = COX,
                start = iso(*start),
                end = iso(*end)
            ),
            Trigger::OnDemand { device, emt, date } => format!(
                concat!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>"#,
                    r#"<odr:object class_id="32820" class_version="1" id="{OBJ}.{dev}.sm" xmlns:odr="{ODR}" xmlns:cox="{COX}"><odr:attributes>"#,
                    "<cox:logical_name>{OBJ}.{dev}.sm</cox:logical_name>",
                    "<odr:comm_profile_reference><cox:logical_name>01005e318011.{emt}.sm</cox:logical_name><cox:class_id>32795</cox:class_id><cox:class_version>1</cox:class_version></odr:comm_profile_reference>",
                    "<odr:qos_profile_reference><cox:logical_name>01005e318013.{emt}.sm</cox:logical_name><cox:class_id>32799</cox:class_id><cox:class_version>1</cox:class_version></odr:qos_profile_reference>",
                    "<odr:meter_reading_date>{y:04}-{m:02}-{d:02}</odr:meter_reading_date>",
                    "</odr:attributes></odr:object>"
                ),
                OBJ = ON_DEMAND_OBJECT,
                dev = device,
                ODR = ODR,
                COX = COX,
                emt = emt,
                y = date.year,
                m = date.month,
                d = date.day
            ),
            Trigger::Limit(limit) => {
                let cap = limit.cap.map_or_else(String::new, |cap| {
                    format!(
                        "<lab:max_power_watts>{}</lab:max_power_watts><lab:duration_seconds>{}</lab:duration_seconds>",
                        cap.watts, cap.seconds
                    )
                });
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><lab:power_limit xmlns:lab="{LAB_LIMIT}"><lab:direction>{}</lab:direction>{cap}</lab:power_limit>"#,
                    limit.direction
                )
            }
        }
    }

    /// Parse an incoming order on the gateway side. The target names the
    /// profile; the body must name the same object.
    pub fn parse(method: &str, path: &str, body: &[u8]) -> io::Result<Self> {
        if (method, path) == ("PUT", LAB_LIMIT_PATH) {
            return parse_limit(body).map(Trigger::Limit);
        }
        let rest = path
            .strip_prefix("/smgw/cosem/ldevs/")
            .ok_or_else(|| invalid("not a WAN-API logical device"))?;
        let (device, rest) = rest
            .split_once(".sm/objects/")
            .ok_or_else(|| invalid("not a WAN-API object"))?;
        logical_device(device).map_err(|_| invalid("invalid logical device"))?;
        let doc = document(body)?;
        let root = doc.root_element();
        match (method, rest.split_once("/methods/")) {
            ("POST", Some((object, "requestHistoricMeterReadings"))) => {
                let taf = Taf::from_object(object)
                    .ok_or_else(|| invalid("no historic export on this object"))?;
                expect_object(
                    root,
                    (TAFB, "requestHistoricMeterReadings_params"),
                    "32784",
                    object,
                    device,
                )?;
                let start = parse_iso(child_text(root, TAFB, "start_date")?)?;
                let end = parse_iso(child_text(root, TAFB, "end_date")?)?;
                if start >= end {
                    return Err(invalid("start_date must precede end_date"));
                }
                Ok(Trigger::Historic {
                    profile: Profile::new(taf, device)?,
                    start,
                    end,
                })
            }
            ("PUT", None) if rest.eq_ignore_ascii_case(ON_DEMAND_OBJECT) => {
                expect_object(root, (ODR, "object"), "32820", ON_DEMAND_OBJECT, device)?;
                let attributes = element(root, ODR, "attributes")?;
                let comm = element(attributes, ODR, "comm_profile_reference")?;
                let emt = child_text(comm, COX, "logical_name")?
                    .strip_prefix("01005e318011.")
                    .and_then(|s| s.strip_suffix(".sm"))
                    .ok_or_else(|| invalid("comm_profile_reference must name an EMT profile"))?;
                logical_device(emt).map_err(|_| invalid("invalid EMT profile name"))?;
                let date = parse_date(child_text(attributes, ODR, "meter_reading_date")?)?;
                Ok(Trigger::OnDemand {
                    device: device.to_owned(),
                    emt: emt.to_owned(),
                    date,
                })
            }
            _ => Err(invalid("not a delivery operation")),
        }
    }
}

fn parse_limit(body: &[u8]) -> io::Result<Limit> {
    let doc = document(body)?;
    let root = doc.root_element();
    if !root.has_tag_name((LAB_LIMIT, "power_limit")) {
        return Err(invalid("expected a power limit"));
    }
    let number = |name| -> io::Result<Option<u32>> {
        if !root.children().any(|n| n.has_tag_name((LAB_LIMIT, name))) {
            return Ok(None);
        }
        child_text(root, LAB_LIMIT, name)?
            .parse()
            .map(Some)
            .map_err(|_| invalid("expected a whole number"))
    };
    let direction: Direction = child_text(root, LAB_LIMIT, "direction")?.parse()?;
    Limit::new(
        direction,
        number("max_power_watts")?,
        number("duration_seconds")?,
    )
}

/// A gateway's refusal (`cor:error`): vendor, event and sub-event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub vendor: String,
    pub event: u32,
    pub sub_event: u32,
}

impl Refusal {
    /// Lab vendor for refusals only the simulator gives.
    pub const LAB_VENDOR: &'static str = "TST";
    /// Lab event: the gateway could not read the meter it must deliver for.
    pub const METER_UNAVAILABLE: u32 = 1;

    /// The meter behind the profile could not be read.
    pub fn meter_unavailable() -> Self {
        Self {
            vendor: Self::LAB_VENDOR.into(),
            event: Self::METER_UNAVAILABLE,
            sub_event: 0,
        }
    }

    /// FNN.16004.1: the order's XML is malformed.
    pub fn malformed() -> Self {
        Self {
            vendor: "FNN".into(),
            event: 16004,
            sub_event: 1,
        }
    }

    pub fn is_meter_unavailable(&self) -> bool {
        self.vendor == Self::LAB_VENDOR && self.event == Self::METER_UNAVAILABLE
    }

    pub fn encode(&self) -> String {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="utf-8"?>"#,
                r#"<cor:error xmlns:cor="{COR}" xmlns:cox="{COX}"><cox:type><cox:version>2</cox:version>"#,
                "<cox:vendor_id>{v}</cox:vendor_id><cox:event_id>{e:05}</cox:event_id><cox:event_sub_id>{s}</cox:event_sub_id>",
                "</cox:type></cor:error>"
            ),
            COR = COR,
            COX = COX,
            v = self.vendor,
            e = self.event,
            s = self.sub_event
        )
    }

    pub fn parse(body: &[u8]) -> io::Result<Self> {
        let doc = document(body)?;
        let root = doc.root_element();
        if !root.has_tag_name((COR, "error")) {
            return Err(invalid("expected a cor:error"));
        }
        let kind = element(root, COX, "type")?;
        let vendor = child_text(kind, COX, "vendor_id")?;
        if vendor.is_empty()
            || vendor.len() > 8
            || !vendor.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(invalid("invalid cor:error vendor"));
        }
        let number = |name| {
            child_text(kind, COX, name)?
                .parse()
                .map_err(|_| invalid("invalid cor:error event"))
        };
        Ok(Self {
            vendor: vendor.to_owned(),
            event: number("event_id")?,
            sub_event: number("event_sub_id")?,
        })
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.vendor, self.event, self.sub_event)
    }
}

impl std::str::FromStr for Refusal {
    type Err = io::Error;

    /// Parse the `VENDOR.EVENT.SUB` form [`Display`](fmt::Display) writes.
    fn from_str(text: &str) -> io::Result<Self> {
        let mut parts = text.splitn(3, '.');
        let (Some(vendor), Some(event), Some(sub)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(invalid("expected VENDOR.EVENT.SUB"));
        };
        if vendor.is_empty()
            || vendor.len() > 8
            || !vendor.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(invalid("invalid refusal vendor"));
        }
        let number = |n: &str| n.parse().map_err(|_| invalid("invalid refusal event"));
        Ok(Self {
            vendor: vendor.to_owned(),
            event: number(event)?,
            sub_event: number(sub)?,
        })
    }
}

fn document(body: &[u8]) -> io::Result<Document<'_>> {
    if body.len() > MAX_BYTES {
        return Err(invalid("WAN-API body exceeds its bound"));
    }
    let text = std::str::from_utf8(body).map_err(|_| invalid("expected UTF-8 XML"))?;
    Document::parse_with_options(
        text,
        ParsingOptions {
            nodes_limit: 128,
            ..Default::default()
        },
    )
    .map_err(|_| invalid("invalid WAN-API XML"))
}

fn expect_object(
    root: Node<'_, '_>,
    name: (&str, &str),
    class: &str,
    object: &str,
    device: &str,
) -> io::Result<()> {
    let id = root.attribute("id").unwrap_or_default();
    let (obj, dev) = id
        .strip_suffix(".sm")
        .and_then(|s| s.split_once('.'))
        .unwrap_or_default();
    if !root.has_tag_name(name)
        || root.attribute("class_id") != Some(class)
        || root.attribute("class_version") != Some("1")
        || !obj.eq_ignore_ascii_case(object)
        || dev != device
    {
        return Err(invalid("the body names another object"));
    }
    Ok(())
}

fn element<'a, 'i>(parent: Node<'a, 'i>, ns: &str, name: &str) -> io::Result<Node<'a, 'i>> {
    let mut found = parent.children().filter(|n| n.has_tag_name((ns, name)));
    match (found.next(), found.next()) {
        (Some(node), None) => Ok(node),
        _ => Err(invalid("expected exactly one WAN-API element")),
    }
}

fn child_text<'a>(parent: Node<'a, '_>, ns: &str, name: &str) -> io::Result<&'a str> {
    Ok(element(parent, ns, name)?.text().unwrap_or_default().trim())
}

/// Days from civil, after Howard Hinnant's algorithm (proleptic Gregorian).
fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil(utc: i64) -> (i32, u8, u8, u8, u8, u8) {
    let z = utc.div_euclid(86_400) + 719_468;
    let secs = utc.rem_euclid(86_400);
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (
        year as i32,
        month as u8,
        day as u8,
        (secs / 3600) as u8,
        (secs % 3600 / 60) as u8,
        (secs % 60) as u8,
    )
}

/// `TYPE_iso8601_datetime` without offset. imsys sends and reads UTC.
fn iso(utc: i64) -> String {
    let (y, mo, d, h, mi, s) = civil(utc);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}")
}

fn parse_date(text: &str) -> io::Result<Date> {
    let b = text.as_bytes();
    let digits = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = text.get(r)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return Err(invalid("expected a YYYY-MM-DD date"));
    };
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !(1..=12).contains(&month) {
        return Err(invalid("expected a YYYY-MM-DD date"));
    }
    // Reject 2026-02-30 and the like by a round trip through day numbers.
    let (y, m, d, ..) = civil(days(year, month, day) * 86_400);
    if (i64::from(y), i64::from(m), i64::from(d)) != (year, month, day) {
        return Err(invalid("no such calendar day"));
    }
    Ok(Date {
        year: y,
        month: m,
        day: d,
    })
}

fn parse_iso(text: &str) -> io::Result<i64> {
    let (date, time) = text
        .split_once('T')
        .ok_or_else(|| invalid("expected an ISO 8601 date-time"))?;
    let date = parse_date(date)?;
    let t = time.as_bytes();
    let part = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = time.get(r)?;
        s.bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| s.parse().ok())?
    };
    let (Some(h), Some(mi), Some(s)) = (part(0..2), part(3..5), part(6..8)) else {
        return Err(invalid("expected hh:mm:ss"));
    };
    if t.len() != 8 || t[2] != b':' || t[5] != b':' || h > 23 || mi > 59 || s > 59 {
        return Err(invalid("expected hh:mm:ss"));
    }
    Ok(
        days(date.year.into(), date.month.into(), date.day.into()) * 86_400
            + h * 3600
            + mi * 60
            + s,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const HISTORIC: &str = include_str!("../tests/fixtures/wan-api-historic-request.xml");
    const ON_DEMAND: &str = include_str!("../tests/fixtures/wan-api-on-demand-request.xml");
    const ERROR: &str = include_str!("../tests/fixtures/wan-api-error.xml");

    #[test]
    fn the_published_examples_parse() {
        let historic = Trigger::parse(
            "POST",
            "/smgw/cosem/ldevs/taf15id.sm/objects/01005e31802f/methods/requestHistoricMeterReadings",
            HISTORIC.as_bytes(),
        )
        .unwrap();
        assert_eq!(
            historic,
            Trigger::Historic {
                profile: Profile::new(Taf::Taf15, "taf15id").unwrap(),
                start: 1_767_225_600,
                end: 1_798_675_200,
            }
        );
        let on_demand = Trigger::parse(
            "PUT",
            "/smgw/cosem/ldevs/tafid.sm/objects/01005e31803b",
            ON_DEMAND.as_bytes(),
        )
        .unwrap();
        let Trigger::OnDemand { emt, date, .. } = on_demand else {
            panic!("expected on-demand")
        };
        assert_eq!(emt, "emtreceiver1");
        assert_eq!((date.year, date.month, date.day), (2025, 12, 19));
        let refusal = Refusal::parse(ERROR.as_bytes()).unwrap();
        assert_eq!(refusal.to_string(), "FNN.16004.1");
        assert_eq!(refusal, Refusal::malformed());
    }

    #[test]
    fn built_orders_round_trip_through_the_gateway_parser() {
        let profile = Profile::new(Taf::Taf7, "taf7-1").unwrap();
        for order in [
            Trigger::historic(profile.clone(), ProfileWindow::new(1_767_225_600).unwrap()),
            Trigger::on_demand("taf7-1", "emt-1", 1_767_225_600 + 86_399).unwrap(),
            Trigger::Limit(Limit::new(Direction::Consumption, Some(4200), Some(900)).unwrap()),
            Trigger::Limit(Limit::new(Direction::Production, None, None).unwrap()),
        ] {
            let parsed = Trigger::parse(order.method(), &order.path(), order.body().as_bytes());
            assert_eq!(parsed.unwrap(), order);
        }
        for refusal in [Refusal::meter_unavailable(), Refusal::malformed()] {
            assert_eq!(
                Refusal::parse(refusal.encode().as_bytes()).unwrap(),
                refusal
            );
            assert_eq!(refusal.to_string().parse::<Refusal>().unwrap(), refusal);
        }
        for text in [
            "",
            "FNN",
            "FNN.1",
            "FNN.x.1",
            "F N.1.1",
            "TOOLONGVENDOR.1.1",
            "FNN.1.-1",
        ] {
            assert!(text.parse::<Refusal>().is_err(), "{text}");
        }
        assert_eq!(lab_profile(), Profile::new(Taf::Taf7, LAB_DEVICE).unwrap());
    }

    #[test]
    fn mismatched_or_malformed_orders_are_refused() {
        let path = "/smgw/cosem/ldevs/taf15id.sm/objects/01005e31802f/methods/requestHistoricMeterReadings";
        for (method, path, body) in [
            ("GET", path, HISTORIC.to_owned()),
            (
                "POST",
                &path.replace("taf15id", "other") as &str,
                HISTORIC.to_owned(),
            ),
            (
                "POST",
                &path.replace("31802f", "318029") as &str,
                HISTORIC.to_owned(),
            ),
            (
                "POST",
                path,
                HISTORIC.replace("2026-01-01T00:00:00", "2027-01-01T00:00:00"),
            ),
            (
                "POST",
                path,
                HISTORIC.replace("2026-01-01T00:00:00", "2026-02-30T00:00:00"),
            ),
            ("POST", path, HISTORIC.replace("32784", "32785")),
            (
                "POST",
                path,
                HISTORIC.replace(
                    "<tafb:end_date>",
                    "<tafb:start_date>x</tafb:start_date><tafb:end_date>",
                ),
            ),
            (
                "PUT",
                "/smgw/cosem/ldevs/tafid.sm/objects/01005e31803b",
                ON_DEMAND.replace("01005e318011.", "01005e318012."),
            ),
            (
                "PUT",
                "/smgw/cosem/ldevs/ta fid.sm/objects/01005e31803b",
                ON_DEMAND.to_owned(),
            ),
        ] {
            assert!(
                Trigger::parse(method, path, body.as_bytes()).is_err(),
                "{method} {path}"
            );
        }
        let limit = Trigger::Limit(Limit::new(Direction::Consumption, Some(1), Some(60)).unwrap());
        for body in [
            limit.body().replace(">60<", ">61<"),
            limit.body().replace("consumption", "both"),
            limit
                .body()
                .replace("<lab:duration_seconds>60</lab:duration_seconds>", ""),
            limit.body().replace("limit:1", "limit:2"),
        ] {
            assert!(Trigger::parse("PUT", LAB_LIMIT_PATH, body.as_bytes()).is_err());
        }
        assert!(Trigger::parse("POST", path, &vec![b' '; MAX_BYTES + 1]).is_err());
        assert!(Profile::new(Taf::Taf7, "").is_err());
        assert!(Profile::new(Taf::Taf7, "a/b").is_err());
    }

    #[test]
    fn utc_dates_convert_both_ways() {
        for utc in [
            0,
            951_782_400,
            1_767_225_600,
            -62_167_219_200,
            253_402_300_799,
        ] {
            assert_eq!(parse_iso(&iso(utc)).unwrap(), utc);
        }
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00");
    }
}
