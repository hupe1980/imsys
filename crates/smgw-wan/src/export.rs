//! The meter values a gateway delivers to an EMT: one meter channel over a
//! three-slot window, as exact `coefficient × 10^scale` values.
//!
//! A lab representation of the content TR-03109-1 v2.0 Annex 2 defines for
//! the EMT-API: gateway, meter, OBIS channel, unit and the captured rows.

use crate::{ProfileWindow, Record, format_recipient, invalid, parse_recipient};
use roxmltree::{Document, Node, ParsingOptions};
use std::{fmt::Write, io, str::FromStr};

/// Namespace of the lab export representation.
pub const NS: &str = "urn:smgw:simulator:meter-export:1";
/// Media type of an unsealed export.
pub const MEDIA_TYPE: &str = "application/xml";
/// The single meter channel the fixture gateway is commissioned for.
pub const METER: &str = "fixture-meter";
/// Active energy import, total.
pub const OBIS: &str = "1-0:1.8.0*255";
/// Largest export accepted before parsing.
pub const MAX_BYTES: usize = 2048;

/// One delivery's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Export {
    /// The gateway that captured and signed the values.
    pub gateway: [u8; 9],
    /// The three quarter-hour slots the export covers.
    pub window: ProfileWindow,
    /// The captured rows, in slot order; fewer than three when the meter missed a slot.
    pub records: Vec<Record>,
}

/// Serialize an export after checking its rows against the window.
pub fn encode(export: &Export) -> io::Result<String> {
    export.window.validate(&export.records)?;
    let mut xml = format!(
        r#"<meterExport xmlns="{NS}" gateway="{}" meter="{METER}" obis="{OBIS}" unit="Wh" firstUtc="{}">"#,
        format_recipient(&export.gateway),
        export.window.first()
    );
    for r in &export.records {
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
    xml.push_str("</meterExport>");
    Ok(xml)
}

fn numeric<T: FromStr>(node: Node<'_, '_>, name: &str) -> io::Result<T> {
    node.attribute(name)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| invalid("invalid numeric export attribute"))
}

/// Parse an export, refusing unknown channels, extra attributes and malformed rows.
pub fn decode(body: &[u8]) -> io::Result<Export> {
    if body.len() > MAX_BYTES {
        return Err(invalid("export exceeds its size bound"));
    }
    let text = std::str::from_utf8(body).map_err(|_| invalid("expected a UTF-8 export"))?;
    let options = ParsingOptions {
        nodes_limit: 32,
        ..Default::default()
    };
    let doc =
        Document::parse_with_options(text, options).map_err(|_| invalid("invalid export XML"))?;
    let root = doc.root_element();
    if !root.has_tag_name((NS, "meterExport"))
        || root.attributes().len() != 5
        || root.attribute("meter") != Some(METER)
        || root.attribute("obis") != Some(OBIS)
        || root.attribute("unit") != Some("Wh")
    {
        return Err(invalid("unexpected export channel"));
    }
    let gateway = parse_recipient(root.attribute("gateway").unwrap_or_default())
        .map_err(|_| invalid("invalid export gateway"))?;
    let window = ProfileWindow::new(numeric(root, "firstUtc")?)?;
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
            return Err(invalid("invalid export record"));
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
    Ok(Export {
        gateway,
        window,
        records,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::FIXTURE_RECIPIENT;

    fn export(records: Vec<Record>) -> Export {
        Export {
            gateway: FIXTURE_RECIPIENT,
            window: ProfileWindow::default(),
            records,
        }
    }

    #[test]
    fn an_empty_export_still_names_its_gateway_and_window() {
        let xml = encode(&Export {
            window: ProfileWindow::new(900).unwrap(),
            ..export(Vec::new())
        })
        .unwrap();
        let back = decode(xml.as_bytes()).unwrap();
        assert_eq!(back.window.first(), 900);
        assert_eq!(back.gateway, FIXTURE_RECIPIENT);
        assert!(back.records.is_empty());
    }

    #[test]
    fn exact_values_survive_and_any_change_of_identity_is_refused() {
        let record = Record {
            reference_utc: 0,
            measured_utc: 2,
            coefficient: -12340,
            scale: -1,
            meter_status: Some(8),
        };
        let original = export(vec![record]);
        let xml = encode(&original).unwrap();
        assert_eq!(decode(xml.as_bytes()).unwrap(), original);
        for other in [
            xml.replace("fixture-meter", "another-meter"),
            xml.replace("Wh", "kWh"),
            xml.replace("firstUtc=\"0\"", "firstUtc=\"1\""),
            xml.replace("meter-export:1", "other:1"),
            xml.replace("referenceUtc=\"0\"", "referenceUtc=\"1\""),
            xml.replace("scale=\"-1\"", "scale=\"-256\""),
            xml.replace("0e5453540000000001", "0f5453540000000001"),
            xml.replace("<record", "<record extra=\"1\""),
        ] {
            assert!(decode(other.as_bytes()).is_err(), "{other}");
        }
        assert!(encode(&export(vec![record, record])).is_err());
        assert!(decode(&vec![b' '; MAX_BYTES + 1]).is_err());
    }
}
