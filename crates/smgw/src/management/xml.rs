//! XML representation of the three scheduled fixture slots.

use super::{ProfileWindow, Record, invalid};
use roxmltree::{Document, Node, ParsingOptions};
use std::{fmt::Write, io, str::FromStr};

const NS: &str = "urn:smgw:simulator:meter-profile:1";
const METER: &str = "fixture-meter";
const OBIS: &str = "1-0:1.8.0*255";

pub(super) fn encode(window: ProfileWindow, records: &[Record]) -> io::Result<String> {
    window.validate(records)?;
    let mut xml = format!(
        r#"<meterProfile xmlns="{NS}" meter="{METER}" obis="{OBIS}" unit="Wh" firstUtc="{}">"#,
        window.first()
    );
    for r in records {
        write!(
            xml,
            r#"<record referenceUtc="{}" measuredUtc="{}" coefficient="{}" scale="{}""#,
            r.reference_utc, r.measured_utc, r.coefficient, r.scale
        )
        .unwrap();
        if let Some(status) = r.meter_status {
            write!(xml, r#" status="{status}""#).unwrap();
        }
        xml.push_str("/>");
    }
    xml.push_str("</meterProfile>");
    Ok(xml)
}

fn numeric<T: FromStr>(node: Node<'_, '_>, name: &str) -> io::Result<T> {
    node.attribute(name)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| invalid("invalid numeric meter profile attribute"))
}

pub(super) fn decode(window: ProfileWindow, body: &[u8]) -> io::Result<Vec<Record>> {
    let text = std::str::from_utf8(body).map_err(|_| invalid("expected UTF-8 meter profile"))?;
    let options = ParsingOptions {
        nodes_limit: 32,
        ..Default::default()
    };
    let doc = Document::parse_with_options(text, options)
        .map_err(|_| invalid("invalid meter profile XML"))?;
    let root = doc.root_element();
    if !root.has_tag_name((NS, "meterProfile"))
        || root.attributes().len() != 4
        || numeric::<i64>(root, "firstUtc")? != window.first()
        || root.attribute("meter") != Some(METER)
        || root.attribute("obis") != Some(OBIS)
        || root.attribute("unit") != Some("Wh")
    {
        return Err(invalid("unexpected meter profile identity or channel"));
    }
    let mut records = Vec::new();
    for node in root.children() {
        if node.is_text() && node.text().is_some_and(|s| s.trim().is_empty()) {
            continue;
        }
        if records.len() == 3
            || !node.has_tag_name((NS, "record"))
            || node.has_children()
            || node.attributes().len() != 4 + usize::from(node.has_attribute("status"))
        {
            return Err(invalid("invalid meter profile record"));
        }
        records.push(Record {
            reference_utc: numeric(node, "referenceUtc")?,
            measured_utc: numeric(node, "measuredUtc")?,
            coefficient: numeric(node, "coefficient")?,
            scale: numeric(node, "scale")?,
            meter_status: node
                .attribute("status")
                .map(|_| numeric(node, "status"))
                .transpose()?,
        });
    }
    window.validate(&records)?;
    Ok(records)
}
