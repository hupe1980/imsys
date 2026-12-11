//! Decode the WAN API v2.0.0 device-information example for a commissioned logical device.

use std::fmt;
use xml::{
    attribute::OwnedAttribute,
    name::OwnedName,
    reader::{ParserConfig, XmlEvent},
};

/// Media type of decoded COSEM XML in the WAN API.
pub const XML_MEDIA_TYPE: &str = "application/vnd.de-dke-k461-ic1+xml";
/// Maximum size of the decoded XML document in this lab profile.
pub const MAX_XML_BYTES: usize = 4 * 1024 * 1024;
/// Maximum element nesting, counting the document element as depth one.
pub const MAX_XML_DEPTH: usize = 32;

const INFO_NS: &str = "urn:k461-dke-de:smgw_info-1";
const EXT_NS: &str = "urn:k461-dke-de:extension-1";
const MAX_VALUE_BYTES: usize = 256;

/// Values read directly from the device-info object, excluding component inventory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Three-character manufacturer identifier.
    pub manufacturer: String,
    /// Firmware version of the gateway itself.
    pub firmware: String,
}

/// Stable failure categories. These carry no peer-provided identifiers or XML.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceInfoError {
    XmlTooLarge,
    XmlTooDeep,
    InvalidXml,
    UnsupportedObject,
    DeviceMismatch,
    InvalidField,
}

impl DeviceInfoError {
    /// A diagnostic suitable for publication in a redacted receipt.
    pub const fn code(self) -> &'static str {
        match self {
            Self::XmlTooLarge => "xml-too-large",
            Self::XmlTooDeep => "xml-too-deep",
            Self::InvalidXml => "invalid-xml",
            Self::UnsupportedObject => "unsupported-object",
            Self::DeviceMismatch => "device-mismatch",
            Self::InvalidField => "invalid-field",
        }
    }
}
impl fmt::Display for DeviceInfoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for DeviceInfoError {}

#[derive(Clone, Copy)]
enum Element {
    Object,
    Attributes,
    LogicalName,
    Device,
    Manufacturer,
    Firmware,
    Inventory,
}

#[derive(Default)]
struct Fields {
    logical_name: Option<String>,
    device: Option<String>,
    manufacturer: Option<String>,
    firmware: Option<String>,
}

impl Fields {
    fn value(&mut self, element: Element) -> Option<&mut Option<String>> {
        match element {
            Element::LogicalName => Some(&mut self.logical_name),
            Element::Device => Some(&mut self.device),
            Element::Manufacturer => Some(&mut self.manufacturer),
            Element::Firmware => Some(&mut self.firmware),
            _ => None,
        }
    }
}

fn check_object(
    name: &OwnedName,
    attributes: &[OwnedAttribute],
    expected: &str,
) -> Result<(), DeviceInfoError> {
    if !matches_name(name, INFO_NS, "object")
        || attributes.len() != 3
        || attribute(attributes, "class_id") != Some("32781")
        || attribute(attributes, "class_version") != Some("1")
    {
        return Err(DeviceInfoError::UnsupportedObject);
    }
    if attribute(attributes, "id") != Some(expected) {
        return Err(DeviceInfoError::DeviceMismatch);
    }
    Ok(())
}

fn field(name: &OwnedName) -> Result<Element, DeviceInfoError> {
    match (name.namespace.as_deref(), name.local_name.as_str()) {
        (Some(EXT_NS), "logical_name") => Ok(Element::LogicalName),
        (Some(INFO_NS), "smgw_id") => Ok(Element::Device),
        (Some(INFO_NS), "manufacturer") => Ok(Element::Manufacturer),
        (Some(INFO_NS), "fw_version") => Ok(Element::Firmware),
        (
            Some(INFO_NS),
            "components" | "ipv4_addresses" | "ipv6_addresses" | "manufacturer_data",
        ) => Ok(Element::Inventory),
        _ => Err(DeviceInfoError::InvalidField),
    }
}

fn attribute<'a>(attrs: &'a [OwnedAttribute], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|attr| attr.name.namespace.is_none() && attr.name.local_name == key)
        .map(|attr| attr.value.as_str())
}

/// `GET` path of the device-information object on `logical_device`.
pub fn path(logical_device: &str) -> Result<String, DeviceInfoError> {
    check_device(logical_device)?;
    Ok(format!(
        "/smgw/cosem/ldevs/{logical_device}/objects/01005e3180a0"
    ))
}

fn check_device(logical_device: &str) -> Result<(), DeviceInfoError> {
    let id = logical_device
        .strip_suffix(".sm")
        .ok_or(DeviceInfoError::DeviceMismatch)?;
    if id.is_empty()
        || id.len() > 63
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(DeviceInfoError::DeviceMismatch);
    }
    Ok(())
}

/// Read the example's unannotated `fw_version` representation. The requested
/// logical device includes its `.sm` suffix. All three identity fields must agree.
/// Unsupported version/active representations require a separate reviewed mapping.
pub fn decode_device_info(xml: &[u8], logical_device: &str) -> Result<DeviceInfo, DeviceInfoError> {
    use DeviceInfoError::*;
    if xml.len() > MAX_XML_BYTES {
        return Err(XmlTooLarge);
    }
    check_device(logical_device)?;
    let expected_object = format!("01005e3180a0.{logical_device}");
    let reader = ParserConfig::new()
        .allow_multiple_root_elements(false)
        .max_entity_expansion_depth(0)
        .max_entity_expansion_length(0)
        .max_name_length(256)
        .max_attributes(64)
        .max_attribute_length(4096)
        .max_data_length(MAX_XML_BYTES)
        .create_reader(xml);
    let mut stack = Vec::with_capacity(MAX_XML_DEPTH);
    let mut fields = Fields::default();
    let mut saw_attributes = false;
    for event in reader {
        match event.map_err(|_| InvalidXml)? {
            XmlEvent::StartDocument { encoding, .. } if !encoding.eq_ignore_ascii_case("UTF-8") => {
                return Err(InvalidXml);
            }
            XmlEvent::Doctype { .. } | XmlEvent::ProcessingInstruction { .. } => {
                return Err(InvalidXml);
            }
            XmlEvent::StartElement {
                name, attributes, ..
            } => {
                if stack.len() == MAX_XML_DEPTH {
                    return Err(XmlTooDeep);
                }
                let element = match stack.last() {
                    None => {
                        check_object(&name, &attributes, &expected_object)?;
                        Element::Object
                    }
                    Some(Element::Object)
                        if !saw_attributes
                            && matches_name(&name, INFO_NS, "attributes")
                            && attributes.is_empty() =>
                    {
                        saw_attributes = true;
                        Element::Attributes
                    }
                    Some(Element::Attributes) => {
                        let element = field(&name)?;
                        if let Some(slot) = fields.value(element)
                            && (!attributes.is_empty() || slot.replace(String::new()).is_some())
                        {
                            return Err(InvalidField);
                        }
                        element
                    }
                    Some(Element::Inventory) => Element::Inventory,
                    _ => return Err(InvalidField),
                };
                stack.push(element);
            }
            XmlEvent::EndElement { .. } => {
                stack.pop();
            }
            XmlEvent::Characters(chunk) | XmlEvent::CData(chunk) | XmlEvent::Whitespace(chunk) => {
                if let Some(Some(value)) = stack.last().and_then(|&element| fields.value(element)) {
                    if value.len() + chunk.len() > MAX_VALUE_BYTES
                        || chunk.chars().any(char::is_control)
                    {
                        return Err(InvalidField);
                    }
                    value.push_str(&chunk);
                } else if !matches!(stack.last(), Some(Element::Inventory))
                    && !chunk.trim().is_empty()
                {
                    return Err(InvalidField);
                }
            }
            _ => {}
        }
    }
    if fields.logical_name.as_deref() != Some(&expected_object)
        || fields.device.as_deref() != Some(logical_device)
    {
        return Err(DeviceMismatch);
    }
    let manufacturer = fields
        .manufacturer
        .filter(|value| value.chars().count() == 3 && !value.chars().any(char::is_whitespace))
        .ok_or(InvalidField)?;
    let firmware = fields
        .firmware
        .filter(|value| !value.trim().is_empty())
        .ok_or(InvalidField)?;
    Ok(DeviceInfo {
        manufacturer,
        firmware,
    })
}

fn matches_name(name: &OwnedName, namespace: &str, local: &str) -> bool {
    name.namespace.as_deref() == Some(namespace) && name.local_name == local
}
