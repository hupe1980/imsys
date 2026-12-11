//! The gateway's side of [`state`](crate::state): write the objects an
//! administrator reads, in the WAN-API 2.0.0 shape the decoders accept.
//!
//! Key material is not part of [`SecurityModule`], so its elements are written
//! empty.

use crate::device_info::DeviceInfo;
use crate::state::{
    FirmwareUpdate, Log, Meters, Object, ObjectError, SecurityModule, TimeSync, WmbusAddress,
};
use std::fmt::Write;

const DEVICE_INFO: &str = "urn:k461-dke-de:smgw_info-1";

/// An XML document under construction; every value is escaped.
struct Xml(String);

impl Xml {
    fn open(&mut self, name: &str) {
        let _ = write!(self.0, "<{name}>");
    }
    fn close(&mut self, name: &str) {
        let _ = write!(self.0, "</{name}>");
    }
    fn field(&mut self, name: &str, value: impl ToString) {
        self.open(name);
        for c in value.to_string().chars() {
            match c {
                '&' => self.0.push_str("&amp;"),
                '<' => self.0.push_str("&lt;"),
                '>' => self.0.push_str("&gt;"),
                c => self.0.push(c),
            }
        }
        self.close(name);
    }
    fn optional(&mut self, name: &str, value: Option<impl ToString>) {
        if let Some(value) = value {
            self.field(name, value);
        }
    }
}

fn object(
    (namespace, class, version): (&str, &str, &str),
    name: &str,
    device: &str,
    fields: impl FnOnce(&mut Xml),
) -> Vec<u8> {
    let mut xml = Xml(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><o:object class_id=\"{class}\" class_version=\"{version}\" id=\"{name}.{device}\" xmlns:o=\"{namespace}\" xmlns:x=\"urn:k461-dke-de:extension-1\"><o:attributes>"
    ));
    xml.field("x:logical_name", format!("{name}.{device}"));
    fields(&mut xml);
    xml.close("o:attributes");
    xml.close("o:object");
    xml.0.into_bytes()
}

fn state(object_: Object, device: &str, fields: impl FnOnce(&mut Xml)) -> Vec<u8> {
    object(object_.class(), object_.logical_name(), device, fields)
}

/// The device-information object.
pub fn device_info(info: &DeviceInfo, device: &str) -> Vec<u8> {
    object((DEVICE_INFO, "32781", "1"), "01005e3180a0", device, |x| {
        x.field("o:smgw_id", device);
        x.field("o:manufacturer", &info.manufacturer);
        x.field("o:fw_version", &info.firmware);
    })
}

/// The time-sync object.
pub fn time_sync(sync: &TimeSync, device: &str) -> Vec<u8> {
    state(Object::TimeSync, device, |x| {
        x.field("o:time_valid", sync.valid);
        x.field("o:current_time", &sync.current_time);
        x.optional("o:last_sync_time", sync.last_sync.as_ref());
        x.optional("o:last_deviation_ok", sync.deviation_ok);
        x.optional("o:last_deviation", sync.deviation);
        x.optional("o:last_rtt", sync.round_trip);
    })
}

/// The security-module object, with key references only.
pub fn security_module(module: &SecurityModule, device: &str) -> Vec<u8> {
    state(Object::SecurityModule, device, |x| {
        for (list, item, material, refs) in [
            (
                "o:root_certificates",
                "o:root_certificate",
                "x:certificate",
                &module.root_certificates,
            ),
            ("o:gwa_keys", "o:gwa_key", "x:key", &module.gwa_keys),
        ] {
            x.open(list);
            for reference in refs {
                x.open(item);
                x.field("x:keyRef", reference);
                x.field(material, "");
                x.close(item);
            }
            x.close(list);
        }
        if let Some(active) = module.external_auth {
            x.open("o:sm_state");
            x.field("o:ext_auth", active);
            x.close("o:sm_state");
        }
    })
}

/// The firmware-update object.
pub fn firmware_update(update: &FirmwareUpdate, device: &str) -> Vec<u8> {
    state(Object::FirmwareUpdate, device, |x| {
        x.field("o:update_status", &update.status);
        x.optional("o:firmware_uri", update.uri.as_ref());
    })
}

/// The wM-Bus meters the gateway sees.
pub fn meters(meters: &Meters, device: &str) -> Vec<u8> {
    fn address(x: &mut Xml, name: &str, a: WmbusAddress) {
        x.open(name);
        x.field("o:manufacturer_ID", a.manufacturer);
        x.field("o:identification_number", a.identification);
        x.field("o:version_ID", a.version);
        x.field("o:device_type", a.device_type);
        x.close(name);
    }
    state(Object::Meters, device, |x| {
        x.open("o:visible_devices");
        for meter in &meters.visible {
            x.open("o:visible_device");
            x.field("o:capture_time", &meter.captured);
            address(x, "o:peer_wMBus_address", meter.peer);
            address(x, "o:meter_identification", meter.meter);
            x.field("o:meter_status", meter.status);
            x.field("o:meter_accessibility", meter.accessibility);
            x.field("o:RSSI_value", meter.rssi);
            x.field("o:wMBus_com_status", meter.com_status);
            x.close("o:visible_device");
        }
        x.close("o:visible_devices");
        x.optional("o:install_mode_enable", meters.install_mode.map(u8::from));
    })
}

/// A page of the system or calibration log. It is written unsigned.
pub fn log(page: &Log, which: Object, device: &str) -> Result<Vec<u8>, ObjectError> {
    if !matches!(which, Object::SystemLog | Object::CalibrationLog) {
        return Err(ObjectError::UnsupportedObject);
    }
    Ok(state(which, device, |x| {
        x.open("o:buffer");
        x.open("o:logbook");
        for entry in &page.entries {
            x.open("o:logentry");
            x.field("x:timestamp", &entry.timestamp);
            x.field("x:record_number", entry.record);
            x.optional("x:repetition_counter", entry.repetitions);
            x.open("x:type");
            x.field("x:version", entry.version);
            x.field("x:vendor_id", &entry.vendor);
            x.field("x:event_id", entry.event);
            x.field("x:event_sub_id", entry.sub_event);
            x.close("x:type");
            if !entry.arguments.is_empty() {
                x.open("x:message_extensions");
                for argument in &entry.arguments {
                    x.field("x:message_extension", argument);
                }
                x.close("x:message_extensions");
            }
            x.close("o:logentry");
        }
        x.close("o:logbook");
        x.close("o:buffer");
    }))
}
