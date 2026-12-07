//! The state decoders against the WAN-API 2.0.0 published examples.
use smgw_wan::state::{
    LogQuery, MAX_LOG_ENTRIES, Object, ObjectError, decode_firmware_update, decode_log,
    decode_meters, decode_security_module, decode_time_sync,
};

/// The logical device every published example names.
const DEVICE: &str = "emfc0a12345678.sm";
const TIME_SYNC: &str = include_str!("fixtures/wan-api-time-sync.xml");
const SECURITY_MODULE: &str = include_str!("fixtures/wan-api-security-module.xml");
const FIRMWARE: &str = include_str!("fixtures/wan-api-firmware-update.xml");
const METERS: &str = include_str!("fixtures/wan-api-meters.xml");
const SYSTEM_LOG: &str = include_str!("fixtures/wan-api-system-log.xml");
const CALIBRATION_LOG: &str = include_str!("fixtures/wan-api-calibration-log.xml");

#[test]
fn the_published_examples_decode() {
    let time = decode_time_sync(TIME_SYNC.as_bytes(), DEVICE).unwrap();
    assert!(time.valid);
    assert_eq!(time.current_time, "2026-02-20T11:53:00");
    assert_eq!(time.last_sync.as_deref(), Some("2026-02-20T00:00:07"));
    assert_eq!(
        (time.deviation_ok, time.deviation, time.round_trip),
        (Some(true), Some(200), Some(1890))
    );

    let module = decode_security_module(SECURITY_MODULE.as_bytes(), DEVICE).unwrap();
    assert_eq!(module.root_certificates, [11, 12]);
    assert_eq!(module.gwa_keys, [13, 14]);
    assert_eq!(module.external_auth, Some(true));

    let firmware = decode_firmware_update(FIRMWARE.as_bytes(), DEVICE).unwrap();
    assert_eq!(firmware.status, "idle");
    assert_eq!(
        firmware.uri.as_deref(),
        Some("/URI-beim-GWA/firmware.datei")
    );

    let meters = decode_meters(METERS.as_bytes(), DEVICE).unwrap();
    assert_eq!(meters.visible.len(), 2);
    assert_eq!(meters.install_mode, Some(true));
    let first = &meters.visible[0];
    assert_eq!(first.captured, "2024-07-01T00:00:00");
    assert_eq!(first.meter.manufacturer, 50000);
    assert_eq!(first.meter.identification, 500_000_000);
    assert_eq!(
        (first.status, first.accessibility, first.rssi),
        (0, 255, 25)
    );
    // The example's identification has nine digits, more than a serial holds.
    assert_eq!(first.meter.identity(), None);

    let log = decode_log(SYSTEM_LOG.as_bytes(), Object::SystemLog, DEVICE).unwrap();
    assert!(log.signed);
    assert_eq!(log.entries.len(), 2);
    let second = &log.entries[1];
    assert_eq!(
        (
            second.record,
            second.vendor.as_str(),
            second.event,
            second.sub_event
        ),
        (2, "FNN", 20011, 6)
    );
    assert_eq!(
        second.arguments,
        ["01005e318021.tafid.sm", "archive_duration"]
    );
    assert_eq!(second.timestamp, "2025-12-01T13:00:00Z");

    let log = decode_log(CALIBRATION_LOG.as_bytes(), Object::CalibrationLog, DEVICE).unwrap();
    assert_eq!(log.entries[0].repetitions, Some(0));
    assert_eq!(log.entries[1].repetitions, None);
}

#[test]
fn a_meter_is_named_by_flag_and_serial() {
    let mut meter = decode_meters(METERS.as_bytes(), DEVICE).unwrap().visible[0].meter;
    // EN 13757-3: three letters of five bits each, A = 1.
    meter.manufacturer = (5 << 10) | (13 << 5) | 8;
    meter.identification = 12_345_678;
    assert_eq!(meter.flag().as_deref(), Some("EMH"));
    assert_eq!(meter.identity().as_deref(), Some("EMH12345678"));
    meter.manufacturer = 0;
    assert_eq!(meter.identity(), None);
}

#[test]
fn another_gateway_object_or_class_is_refused() {
    let other = "emfc0b12345678.sm";
    assert_eq!(
        decode_time_sync(TIME_SYNC.as_bytes(), other),
        Err(ObjectError::DeviceMismatch)
    );
    // Only the logical name names gateway B: still refused.
    let mixed = TIME_SYNC.replacen(
        "<cox:logical_name>01005e31803a.emfc0a12345678.sm",
        "<cox:logical_name>01005e31803a.emfc0b12345678.sm",
        1,
    );
    assert_eq!(
        decode_time_sync(mixed.as_bytes(), DEVICE),
        Err(ObjectError::DeviceMismatch)
    );
    // The firmware body is no time-sync answer.
    assert_eq!(
        decode_time_sync(FIRMWARE.as_bytes(), DEVICE),
        Err(ObjectError::UnsupportedObject)
    );
    // A system log handed in as the calibration log names the wrong object.
    assert_eq!(
        decode_log(SYSTEM_LOG.as_bytes(), Object::CalibrationLog, DEVICE),
        Err(ObjectError::DeviceMismatch)
    );
    let unknown = FIRMWARE.replace("urn:k461-dke-de:fw_update-1", "urn:k461-dke-de:fw_update-2");
    assert_eq!(
        decode_firmware_update(unknown.as_bytes(), DEVICE),
        Err(ObjectError::UnsupportedObject)
    );
    assert_eq!(
        decode_time_sync(TIME_SYNC.as_bytes(), "../x.sm"),
        Err(ObjectError::DeviceMismatch)
    );
}

#[test]
fn unknown_repeated_and_malformed_elements_are_refused() {
    for changed in [
        TIME_SYNC
            .replace("<tss:last_rtt>", "<tss:last_rtt_ms>")
            .replace("</tss:last_rtt>", "</tss:last_rtt_ms>"),
        TIME_SYNC.replace("<tss:time_valid>true", "<tss:time_valid>yes"),
        TIME_SYNC.replace("2026-02-20T11:53:00", "20.02.2026 11:53"),
        TIME_SYNC.replace(
            "<tss:last_rtt>1890</tss:last_rtt>",
            "<tss:last_rtt>1890</tss:last_rtt><tss:last_rtt>1</tss:last_rtt>",
        ),
        TIME_SYNC.replace("<tss:time_valid>true</tss:time_valid>", ""),
    ] {
        assert_eq!(
            decode_time_sync(changed.as_bytes(), DEVICE),
            Err(ObjectError::InvalidField),
            "{changed}"
        );
    }
    let doctype = TIME_SYNC.replacen("<!--", "<!DOCTYPE x [<!ENTITY a \"b\">]><!--", 1);
    assert_eq!(
        decode_time_sync(doctype.as_bytes(), DEVICE),
        Err(ObjectError::InvalidXml)
    );
    let vendor = SYSTEM_LOG.replace("<cox:vendor_id>FNN", "<cox:vendor_id>FN N");
    assert_eq!(
        decode_log(vendor.as_bytes(), Object::SystemLog, DEVICE),
        Err(ObjectError::InvalidField)
    );
}

#[test]
fn every_object_is_bounded() {
    for object in Object::ALL {
        let padding = " ".repeat(object.max_bytes());
        let body = TIME_SYNC.replacen("<tss:attributes>", &format!("<tss:attributes>{padding}"), 1);
        let refused = match object {
            Object::TimeSync => decode_time_sync(body.as_bytes(), DEVICE).err(),
            Object::SecurityModule => decode_security_module(body.as_bytes(), DEVICE).err(),
            Object::FirmwareUpdate => decode_firmware_update(body.as_bytes(), DEVICE).err(),
            Object::Meters => decode_meters(body.as_bytes(), DEVICE).err(),
            log => decode_log(body.as_bytes(), log, DEVICE).err(),
        };
        assert_eq!(refused, Some(ObjectError::TooLarge), "{object:?}");
    }
    // SR-001: a 5 MiB system log is refused before parsing.
    let huge = vec![b' '; 5 * 1024 * 1024];
    assert_eq!(
        decode_log(&huge, Object::SystemLog, DEVICE),
        Err(ObjectError::TooLarge)
    );
    // One entry more than a page holds.
    let entry = SYSTEM_LOG
        .split("<prog:logentry>")
        .nth(1)
        .unwrap()
        .split("</prog:logentry>")
        .next()
        .unwrap();
    let entries = format!("<prog:logentry>{entry}</prog:logentry>").repeat(MAX_LOG_ENTRIES + 1);
    let (head, tail) = SYSTEM_LOG.split_once("<prog:logbook>").unwrap();
    let tail = tail.split_once("</prog:logbook>").unwrap().1;
    let long = format!("{head}<prog:logbook>{entries}</prog:logbook>{tail}");
    assert!(long.len() < Object::SystemLog.max_bytes());
    assert_eq!(
        decode_log(long.as_bytes(), Object::SystemLog, DEVICE),
        Err(ObjectError::TooMany)
    );
}

#[test]
fn paths_name_the_object_and_never_the_consumer_log() {
    assert_eq!(
        Object::TimeSync.path(DEVICE).unwrap(),
        "/smgw/cosem/ldevs/emfc0a12345678.sm/objects/01005e31803a"
    );
    assert_eq!(
        LogQuery {
            from_index: Some(3),
            count: Some(100)
        }
        .path(Object::SystemLog, DEVICE)
        .unwrap(),
        "/smgw/cosem/ldevs/emfc0a12345678.sm/objects/0000636201ff?q.chronoOrder=true&q.count=100&q.fromidx=3"
    );
    assert_eq!(
        LogQuery::default().path(Object::Meters, DEVICE),
        Err(ObjectError::UnsupportedObject)
    );
    assert_eq!(
        LogQuery {
            from_index: None,
            count: Some(0)
        }
        .path(Object::SystemLog, DEVICE),
        Err(ObjectError::InvalidField)
    );
    // SR-003: no object reads the consumer log or a meter's values.
    for object in Object::ALL {
        assert_ne!(object.logical_name(), "0000636203ff");
        assert!(!object.path(DEVICE).unwrap().contains("01005e31802f"));
    }
}
