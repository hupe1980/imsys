//! The gateway's own state, read over the WAN-API 2.0.0 (TR-03109-1 v2.0):
//! time synchronization, security module, firmware update, the wM-Bus meters
//! it sees, and its system and calibration logs.
//!
//! Each [`Object`] has its request path and a bounded decoder. A decoder
//! refuses a body over the object's bound, a DTD, an unknown namespace or
//! element, and any identity other than the commissioned logical device, in
//! the `id` attribute and in `logical_name` alike. Nothing here reads meter
//! values, and the consumer log (`0000636203ff`) has no path at all: it is
//! the consumer's, never the administrator's (PP-0073 FDP_ACF.1.4).
//!
//! Timestamps stay the gateway's text (`xs:dateTime`), checked for shape
//! only: the published examples carry both zoned and unzoned times.

use roxmltree::{Document, Node, ParsingOptions};
use std::fmt;

const COX: &str = "urn:k461-dke-de:extension-1";
const TIME_SYNC: &str = "urn:k461-dke-de:timesyncstatus-1";
const SECURITY_MODULE: &str = "urn:k461-dke-de:security_module-1";
const FW_UPDATE: &str = "urn:k461-dke-de:fw_update-1";
const WMBUS: &str = "urn:k461-dke-de:wmbus_address_setup-1";
const PROFILE: &str = "urn:k461-dke-de:profile_generic-1";
/// Longest text a single value may carry.
const MAX_TEXT: usize = 256;
/// Most entries one log answer may carry; ask again from the next index.
pub const MAX_LOG_ENTRIES: usize = 2_000;
/// Most meters one gateway answer may list.
pub const MAX_METERS: usize = 256;
const MAX_EXTENSIONS: usize = 8;

/// A read-only state object of the gateway.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Object {
    /// `FA.ReadTimeSyncStatus`, IC 32845.
    TimeSync,
    /// `FA.ReadSecmodState`, IC 32783.
    SecurityModule,
    /// `FA.ReadFwUpdateConfig`, IC 32782.
    FirmwareUpdate,
    /// `FA.ListIdentifiedMeters`, IC 32805.
    Meters,
    /// `FA.ExportSysLog`, Profile Generic of events.
    SystemLog,
    /// `FA.ExportCalLog`, Profile Generic of events.
    CalibrationLog,
}

impl Object {
    /// Every object an administrator may read, in display order.
    pub const ALL: [Self; 6] = [
        Self::TimeSync,
        Self::SecurityModule,
        Self::FirmwareUpdate,
        Self::Meters,
        Self::SystemLog,
        Self::CalibrationLog,
    ];

    /// The COSEM logical name of the object, as the WAN-API writes it.
    pub const fn logical_name(self) -> &'static str {
        match self {
            Self::TimeSync => "01005e31803a",
            Self::SecurityModule => "01005e3180a2",
            Self::FirmwareUpdate => "01005e3180a1",
            Self::Meters => "01005e3180ab",
            Self::SystemLog => "0000636201ff",
            Self::CalibrationLog => "0000636202ff",
        }
    }

    pub(crate) const fn class(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::TimeSync => (TIME_SYNC, "32845", "0"),
            Self::SecurityModule => (SECURITY_MODULE, "32783", "1"),
            Self::FirmwareUpdate => (FW_UPDATE, "32782", "1"),
            Self::Meters => (WMBUS, "32805", "1"),
            Self::SystemLog | Self::CalibrationLog => (PROFILE, "7", "1"),
        }
    }

    /// The largest answer this object may have.
    pub const fn max_bytes(self) -> usize {
        match self {
            Self::TimeSync | Self::FirmwareUpdate => 16 * 1024,
            Self::SecurityModule => 64 * 1024,
            Self::Meters => 512 * 1024,
            Self::SystemLog | Self::CalibrationLog => 4 * 1024 * 1024,
        }
    }

    /// `GET` path of the object on `logical_device` (`<smgw_id>.sm`).
    pub fn path(self, logical_device: &str) -> Result<String, ObjectError> {
        check_device(logical_device)?;
        Ok(format!(
            "/smgw/cosem/ldevs/{logical_device}/objects/{}",
            self.logical_name()
        ))
    }
}

/// Which entries of a log to read. A repeat fetch passes the next record
/// number as `from_index` and gets only what is new.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogQuery {
    /// First record number to return.
    pub from_index: Option<u64>,
    /// Most entries to return, at most [`MAX_LOG_ENTRIES`].
    pub count: Option<u32>,
}

impl LogQuery {
    /// `GET` path and query for a log on `logical_device`, oldest first.
    pub fn path(self, log: Object, logical_device: &str) -> Result<String, ObjectError> {
        if !matches!(log, Object::SystemLog | Object::CalibrationLog) {
            return Err(ObjectError::UnsupportedObject);
        }
        let count = self.count.unwrap_or(MAX_LOG_ENTRIES as u32);
        if count == 0 || count as usize > MAX_LOG_ENTRIES {
            return Err(ObjectError::InvalidField);
        }
        let mut path = log.path(logical_device)?;
        path.push_str("?q.chronoOrder=true&q.count=");
        path.push_str(&count.to_string());
        if let Some(index) = self.from_index {
            path.push_str("&q.fromidx=");
            path.push_str(&index.to_string());
        }
        Ok(path)
    }
}

/// Stable failure categories. They carry no peer-provided text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectError {
    /// The body exceeds the object's bound.
    TooLarge,
    /// Not well-formed UTF-8 XML, or it declares a DTD.
    InvalidXml,
    /// Another object, class or version.
    UnsupportedObject,
    /// The body names another logical device.
    DeviceMismatch,
    /// A missing, repeated, unknown or malformed element.
    InvalidField,
    /// More entries than one answer may carry.
    TooMany,
}

impl ObjectError {
    /// A diagnostic for a redacted receipt.
    pub const fn code(self) -> &'static str {
        match self {
            Self::TooLarge => "too-large",
            Self::InvalidXml => "invalid-xml",
            Self::UnsupportedObject => "unsupported-object",
            Self::DeviceMismatch => "device-mismatch",
            Self::InvalidField => "invalid-field",
            Self::TooMany => "too-many",
        }
    }
}
impl fmt::Display for ObjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}
impl std::error::Error for ObjectError {}

/// The gateway's view of its clock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeSync {
    /// The gateway holds a valid time.
    pub valid: bool,
    /// The gateway's time when it answered.
    pub current_time: String,
    /// The last successful synchronization.
    pub last_sync: Option<String>,
    /// The last measured deviation was within tolerance.
    pub deviation_ok: Option<bool>,
    /// The last measured deviation, as the gateway reports it.
    pub deviation: Option<i64>,
    /// The last round-trip time, as the gateway reports it.
    pub round_trip: Option<u64>,
}

/// What the security module holds, by key reference; no key material.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SecurityModule {
    /// Key references of the root certificates.
    pub root_certificates: Vec<u32>,
    /// Key references of the administrator's keys.
    pub gwa_keys: Vec<u32>,
    /// External authentication is active, when the gateway says.
    pub external_auth: Option<bool>,
}

/// The firmware update process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FirmwareUpdate {
    /// The process state, such as `idle`.
    pub status: String,
    /// The last update's URI at the administrator.
    pub uri: Option<String>,
}

/// A wM-Bus address: manufacturer, identification, version, device type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WmbusAddress {
    /// The manufacturer field (EN 13757-3), three letters packed.
    pub manufacturer: u16,
    /// The identification number, as the WAN-API writes it.
    pub identification: u32,
    /// The version field.
    pub version: u8,
    /// The device type (medium).
    pub device_type: u8,
}

impl WmbusAddress {
    /// The manufacturer's FLAG, such as `EMH`, when the field packs three letters.
    pub fn flag(self) -> Option<String> {
        let letters = [10, 5, 0].map(|shift| ((self.manufacturer >> shift) & 0x1f) as u8);
        letters
            .iter()
            .all(|&l| (1..=26).contains(&l))
            .then(|| letters.iter().map(|&l| char::from(b'@' + l)).collect())
    }

    /// The meter's DIN 43863-5 style identity, FLAG and eight-digit serial,
    /// such as `EMH12345678`; `None` when either is out of range.
    pub fn identity(self) -> Option<String> {
        let flag = self.flag()?;
        (self.identification <= 99_999_999).then(|| format!("{flag}{:08}", self.identification))
    }
}

/// One meter the gateway sees on its wM-Bus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentifiedMeter {
    /// When the gateway last received the meter.
    pub captured: String,
    /// The address the radio telegram came from.
    pub peer: WmbusAddress,
    /// The meter's own identification.
    pub meter: WmbusAddress,
    /// Meter status byte.
    pub status: u8,
    /// Meter accessibility byte.
    pub accessibility: u8,
    /// Received signal strength, as the gateway reports it.
    pub rssi: i16,
    /// wM-Bus communication status.
    pub com_status: u8,
}

/// The meters a gateway sees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meters {
    /// Visible devices, in the gateway's order.
    pub visible: Vec<IdentifiedMeter>,
    /// Install mode is on.
    pub install_mode: Option<bool>,
}

/// One log entry: an event in the gateway's numbering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    /// The entry's time.
    pub timestamp: String,
    /// The log's sequence number; gaps mean the gateway's ring overflowed.
    pub record: u64,
    /// The event type's version.
    pub version: u32,
    /// The vendor that defines the event, such as `FNN`.
    pub vendor: String,
    /// The event number.
    pub event: u32,
    /// The sub-event number.
    pub sub_event: u32,
    /// How often the event repeated, when the gateway counts it.
    pub repetitions: Option<u32>,
    /// The message's arguments, in order.
    pub arguments: Vec<String>,
}

/// A page of a system or calibration log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Log {
    /// Entries in the gateway's order.
    pub entries: Vec<LogEntry>,
    /// The gateway signed the page.
    pub signed: bool,
}

/// Read the time-sync object of `logical_device`.
pub fn decode_time_sync(body: &[u8], logical_device: &str) -> Result<TimeSync, ObjectError> {
    let doc = parse(body, Object::TimeSync, 64)?;
    let attrs = attributes(&doc, Object::TimeSync, logical_device)?;
    let mut fields = Fields::new(
        attrs,
        TIME_SYNC,
        &[
            "time_valid",
            "current_time",
            "last_sync_time",
            "last_deviation_ok",
            "last_deviation",
            "last_rtt",
        ],
    )?;
    Ok(TimeSync {
        valid: boolean(fields.required("time_valid")?)?,
        current_time: timestamp(fields.required("current_time")?)?,
        last_sync: fields
            .optional("last_sync_time")
            .map(timestamp)
            .transpose()?,
        deviation_ok: fields
            .optional("last_deviation_ok")
            .map(boolean)
            .transpose()?,
        deviation: fields.optional("last_deviation").map(number).transpose()?,
        round_trip: fields.optional("last_rtt").map(number).transpose()?,
    })
}

/// Read the security-module object of `logical_device`. Key material is
/// skipped; only key references are kept.
pub fn decode_security_module(
    body: &[u8],
    logical_device: &str,
) -> Result<SecurityModule, ObjectError> {
    let doc = parse(body, Object::SecurityModule, 1024)?;
    let attrs = attributes(&doc, Object::SecurityModule, logical_device)?;
    let mut fields = Fields::new(
        attrs,
        SECURITY_MODULE,
        &["root_certificates", "gwa_keys", "sm_state"],
    )?;
    let root_certificates = key_refs(
        fields.node("root_certificates"),
        "root_certificate",
        "certificate",
    )?;
    let gwa_keys = key_refs(fields.node("gwa_keys"), "gwa_key", "key")?;
    let external_auth = match fields.node("sm_state") {
        Some(state) => {
            let mut state = Fields::new(
                state,
                SECURITY_MODULE,
                &["ext_auth", "manufacture_specific"],
            )?;
            state.optional("ext_auth").map(boolean).transpose()?
        }
        None => None,
    };
    Ok(SecurityModule {
        root_certificates,
        gwa_keys,
        external_auth,
    })
}

/// Read the firmware-update object of `logical_device`.
pub fn decode_firmware_update(
    body: &[u8],
    logical_device: &str,
) -> Result<FirmwareUpdate, ObjectError> {
    let doc = parse(body, Object::FirmwareUpdate, 64)?;
    let attrs = attributes(&doc, Object::FirmwareUpdate, logical_device)?;
    let mut fields = Fields::new(attrs, FW_UPDATE, &["update_status", "firmware_uri"])?;
    let status = fields.required("update_status")?;
    if status.is_empty()
        || !status
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(ObjectError::InvalidField);
    }
    Ok(FirmwareUpdate {
        status: status.to_owned(),
        uri: fields.optional("firmware_uri").map(str::to_owned),
    })
}

/// Read the wM-Bus meters `logical_device` sees.
pub fn decode_meters(body: &[u8], logical_device: &str) -> Result<Meters, ObjectError> {
    let doc = parse(body, Object::Meters, 64 * (MAX_METERS + 2))?;
    let attrs = attributes(&doc, Object::Meters, logical_device)?;
    let mut fields = Fields::new(
        attrs,
        WMBUS,
        &[
            "visible_devices",
            "install_mode_enable",
            "max_size",
            "cleanup_time",
        ],
    )?;
    let mut visible = Vec::new();
    if let Some(list) = fields.node("visible_devices") {
        for device in elements(list) {
            if !device.has_tag_name((WMBUS, "visible_device")) {
                return Err(ObjectError::InvalidField);
            }
            if visible.len() == MAX_METERS {
                return Err(ObjectError::TooMany);
            }
            visible.push(meter(device)?);
        }
    }
    let install_mode = fields
        .optional("install_mode_enable")
        .map(|v| match v {
            "0" | "false" => Ok(false),
            "1" | "true" => Ok(true),
            _ => Err(ObjectError::InvalidField),
        })
        .transpose()?;
    Ok(Meters {
        visible,
        install_mode,
    })
}

/// Read a page of the system or calibration log of `logical_device`.
pub fn decode_log(body: &[u8], log: Object, logical_device: &str) -> Result<Log, ObjectError> {
    if !matches!(log, Object::SystemLog | Object::CalibrationLog) {
        return Err(ObjectError::UnsupportedObject);
    }
    let doc = parse(body, log, 40 * (MAX_LOG_ENTRIES + 4))?;
    let attrs = attributes(&doc, log, logical_device)?;
    let mut fields = Fields::new(attrs, PROFILE, &["capture_objects", "buffer", "signature"])?;
    if let Some(captured) = fields.node("capture_objects") {
        for object in elements(captured) {
            if !object.has_tag_name((PROFILE, "capture_object")) {
                return Err(ObjectError::InvalidField);
            }
            let mut inner =
                Fields::new(object, COX, &["logical_name", "class_id", "class_version"])?;
            if inner.required("class_id")? != "32819" {
                return Err(ObjectError::UnsupportedObject);
            }
        }
    }
    let mut entries = Vec::new();
    if let Some(buffer) = fields.node("buffer") {
        for book in elements(buffer) {
            if !book.has_tag_name((PROFILE, "logbook")) {
                return Err(ObjectError::InvalidField);
            }
            for entry in elements(book) {
                if !entry.has_tag_name((PROFILE, "logentry")) {
                    return Err(ObjectError::InvalidField);
                }
                if entries.len() == MAX_LOG_ENTRIES {
                    return Err(ObjectError::TooMany);
                }
                entries.push(log_entry(entry)?);
            }
        }
    }
    Ok(Log {
        entries,
        signed: fields.optional("signature").is_some_and(|s| !s.is_empty()),
    })
}

fn key_refs(
    list: Option<Node<'_, '_>>,
    item: &str,
    value: &'static str,
) -> Result<Vec<u32>, ObjectError> {
    let Some(list) = list else {
        return Ok(Vec::new());
    };
    elements(list)
        .map(|entry| {
            if !entry.has_tag_name((SECURITY_MODULE, item)) {
                return Err(ObjectError::InvalidField);
            }
            let mut inner = Fields::new(entry, COX, &["keyRef", value])?;
            // Key material is never kept; it only has to be there.
            inner.node(value).ok_or(ObjectError::InvalidField)?;
            number(inner.required("keyRef")?)
        })
        .collect()
}

fn meter(device: Node<'_, '_>) -> Result<IdentifiedMeter, ObjectError> {
    let mut fields = Fields::new(
        device,
        WMBUS,
        &[
            "capture_time",
            "peer_wMBus_address",
            "meter_identification",
            "meter_status",
            "meter_accessibility",
            "RSSI_value",
            "wMBus_com_status",
        ],
    )?;
    let address = |node: Option<Node<'_, '_>>| {
        let mut a = Fields::new(
            node.ok_or(ObjectError::InvalidField)?,
            WMBUS,
            &[
                "manufacturer_ID",
                "identification_number",
                "version_ID",
                "device_type",
            ],
        )?;
        Ok::<_, ObjectError>(WmbusAddress {
            manufacturer: number(a.required("manufacturer_ID")?)?,
            identification: number(a.required("identification_number")?)?,
            version: number(a.required("version_ID")?)?,
            device_type: number(a.required("device_type")?)?,
        })
    };
    Ok(IdentifiedMeter {
        captured: timestamp(fields.required("capture_time")?)?,
        peer: address(fields.node("peer_wMBus_address"))?,
        meter: address(fields.node("meter_identification"))?,
        status: number(fields.required("meter_status")?)?,
        accessibility: number(fields.required("meter_accessibility")?)?,
        rssi: number(fields.required("RSSI_value")?)?,
        com_status: number(fields.required("wMBus_com_status")?)?,
    })
}

fn log_entry(entry: Node<'_, '_>) -> Result<LogEntry, ObjectError> {
    let mut fields = Fields::new(
        entry,
        COX,
        &[
            "timestamp",
            "record_number",
            "repetition_counter",
            "type",
            "message_extensions",
        ],
    )?;
    let kind = fields.node("type").ok_or(ObjectError::InvalidField)?;
    let mut kind = Fields::new(
        kind,
        COX,
        &["version", "vendor_id", "event_id", "event_sub_id"],
    )?;
    let vendor = kind.required("vendor_id")?;
    if vendor.len() != 3 || !vendor.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(ObjectError::InvalidField);
    }
    let mut arguments = Vec::new();
    if let Some(list) = fields.node("message_extensions") {
        for argument in elements(list) {
            if !argument.has_tag_name((COX, "message_extension"))
                || arguments.len() == MAX_EXTENSIONS
            {
                return Err(ObjectError::InvalidField);
            }
            arguments.push(text(argument)?.to_owned());
        }
    }
    Ok(LogEntry {
        timestamp: timestamp(fields.required("timestamp")?)?,
        record: number(fields.required("record_number")?)?,
        version: number(kind.required("version")?)?,
        vendor: vendor.to_owned(),
        event: number(kind.required("event_id")?)?,
        sub_event: number(kind.required("event_sub_id")?)?,
        repetitions: fields
            .optional("repetition_counter")
            .map(number)
            .transpose()?,
        arguments,
    })
}

/// The children of an object element, each named at most once and only from
/// the given set in the given namespace (`logical_name` aside).
struct Fields<'a, 'i> {
    found: Vec<(&'static str, Node<'a, 'i>)>,
}

impl<'a, 'i> Fields<'a, 'i> {
    fn new(parent: Node<'a, 'i>, ns: &str, names: &[&'static str]) -> Result<Self, ObjectError> {
        let mut found: Vec<(&'static str, Node<'a, 'i>)> = Vec::new();
        for child in elements(parent) {
            let tag = child.tag_name();
            if tag.namespace() == Some(COX) && tag.name() == "logical_name" && ns != COX {
                continue;
            }
            let name = names
                .iter()
                .find(|&&n| tag.namespace() == Some(ns) && tag.name() == n)
                .ok_or(ObjectError::InvalidField)?;
            if found.iter().any(|(n, _)| n == name) {
                return Err(ObjectError::InvalidField);
            }
            found.push((name, child));
        }
        Ok(Self { found })
    }

    fn node(&mut self, name: &str) -> Option<Node<'a, 'i>> {
        let at = self.found.iter().position(|(n, _)| *n == name)?;
        Some(self.found.swap_remove(at).1)
    }

    fn optional(&mut self, name: &str) -> Option<&'a str> {
        self.node(name).map(|n| n.text().unwrap_or_default().trim())
    }

    fn required(&mut self, name: &str) -> Result<&'a str, ObjectError> {
        let node = self.node(name).ok_or(ObjectError::InvalidField)?;
        text(node)
    }
}

fn text<'a>(node: Node<'a, '_>) -> Result<&'a str, ObjectError> {
    if node.children().any(|c| c.is_element()) {
        return Err(ObjectError::InvalidField);
    }
    let value = node.text().unwrap_or_default().trim();
    if value.len() > MAX_TEXT || value.chars().any(char::is_control) {
        return Err(ObjectError::InvalidField);
    }
    Ok(value)
}

fn elements<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(Node::is_element)
}

fn parse(body: &[u8], object: Object, nodes: usize) -> Result<Document<'_>, ObjectError> {
    if body.len() > object.max_bytes() {
        return Err(ObjectError::TooLarge);
    }
    let text = std::str::from_utf8(body).map_err(|_| ObjectError::InvalidXml)?;
    // Comments and whitespace count as nodes; the published examples carry both.
    Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: u32::try_from(nodes * 4).unwrap_or(u32::MAX),
            ..Default::default()
        },
    )
    .map_err(|e| match e {
        roxmltree::Error::NodesLimitReached => ObjectError::TooMany,
        _ => ObjectError::InvalidXml,
    })
}

/// The object element's `attributes` child, after binding the object to its
/// class and both identity fields to `logical_device`.
fn attributes<'a, 'i>(
    doc: &'a Document<'i>,
    object: Object,
    logical_device: &str,
) -> Result<Node<'a, 'i>, ObjectError> {
    check_device(logical_device)?;
    let (ns, class, version) = object.class();
    let root = doc.root_element();
    if !root.has_tag_name((ns, "object"))
        || root.attribute("class_id") != Some(class)
        || root.attribute("class_version") != Some(version)
    {
        return Err(ObjectError::UnsupportedObject);
    }
    let expected = format!("{}.{logical_device}", object.logical_name());
    if root.attribute("id") != Some(expected.as_str()) {
        return Err(ObjectError::DeviceMismatch);
    }
    let mut children = elements(root);
    let attrs = match (children.next(), children.next()) {
        (Some(node), None) if node.has_tag_name((ns, "attributes")) => node,
        _ => return Err(ObjectError::InvalidField),
    };
    let mut names = elements(attrs).filter(|n| n.has_tag_name((COX, "logical_name")));
    match (names.next(), names.next()) {
        (Some(name), None) if text(name)? == expected => Ok(attrs),
        (Some(_), None) => Err(ObjectError::DeviceMismatch),
        _ => Err(ObjectError::InvalidField),
    }
}

fn check_device(logical_device: &str) -> Result<(), ObjectError> {
    let id = logical_device
        .strip_suffix(".sm")
        .ok_or(ObjectError::DeviceMismatch)?;
    if id.is_empty()
        || id.len() > 63
        || !id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(ObjectError::DeviceMismatch);
    }
    Ok(())
}

fn boolean(value: &str) -> Result<bool, ObjectError> {
    match value {
        "true" | "1" => Ok(true),
        "false" | "0" => Ok(false),
        _ => Err(ObjectError::InvalidField),
    }
}

fn number<T: std::str::FromStr>(value: &str) -> Result<T, ObjectError> {
    value.parse().map_err(|_| ObjectError::InvalidField)
}

/// `xs:dateTime` shape: `YYYY-MM-DDThh:mm:ss`, optional fraction and zone.
fn timestamp(value: &str) -> Result<String, ObjectError> {
    let b = value.as_bytes();
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|s| s.iter().all(u8::is_ascii_digit));
    let shaped = b.len() >= 19
        && b.len() <= 35
        && digits(0..4)
        && b[4] == b'-'
        && digits(5..7)
        && b[7] == b'-'
        && digits(8..10)
        && b[10] == b'T'
        && digits(11..13)
        && b[13] == b':'
        && digits(14..16)
        && b[16] == b':'
        && digits(17..19)
        && b[19..]
            .iter()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'Z' | b'+' | b'-' | b':'));
    if shaped {
        Ok(value.to_owned())
    } else {
        Err(ObjectError::InvalidField)
    }
}
