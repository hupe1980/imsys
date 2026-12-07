use smgw_wan::device_info::{
    DeviceInfo, DeviceInfoError, MAX_XML_BYTES, MAX_XML_DEPTH, decode_device_info,
};

const XML: &str = include_str!("fixtures/device-info-synthetic.xml");
const DEVICE: &str = "elab0100000001.sm";

fn decode(xml: &str) -> Result<DeviceInfo, DeviceInfoError> {
    decode_device_info(xml.as_bytes(), DEVICE)
}

#[test]
fn reads_gateway_firmware_and_manufacturer_from_the_bound_object() {
    let info = decode(XML).unwrap();
    assert_eq!(info.manufacturer, "LAB");
    assert_eq!(info.firmware, "lab-7.0");
    let encoded = XML.replace("lab-7.0", "lab-7&amp;8");
    assert_eq!(decode(&encoded).unwrap().firmware, "lab-7&8");
    let renamed_prefix = XML
        .replace("xmlns:x=", "xmlns:alt=")
        .replace("x:logical_name", "alt:logical_name");
    assert_eq!(decode(&renamed_prefix).unwrap(), info);
}

#[test]
fn binds_class_version_and_all_three_identity_fields() {
    for (from, to, reason) in [
        (
            "class_id=\"32781\"",
            "class_id=\"32782\"",
            DeviceInfoError::UnsupportedObject,
        ),
        (
            "class_version=\"1\"",
            "class_version=\"2\"",
            DeviceInfoError::UnsupportedObject,
        ),
        (
            "id=\"01005e3180a0",
            "id=\"01005e3180a1",
            DeviceInfoError::DeviceMismatch,
        ),
        (
            "<x:logical_name>01005e3180a0",
            "<x:logical_name>01005e3180a1",
            DeviceInfoError::DeviceMismatch,
        ),
        (
            "<smgw_id>elab01",
            "<smgw_id>elab02",
            DeviceInfoError::DeviceMismatch,
        ),
    ] {
        assert_eq!(decode(&XML.replace(from, to)), Err(reason));
    }
    assert_eq!(
        decode_device_info(XML.as_bytes(), "another.sm"),
        Err(DeviceInfoError::DeviceMismatch)
    );
    let wrong_namespace = XML.replace("urn:k461-dke-de:smgw_info-1", "urn:other");
    assert_eq!(
        decode(&wrong_namespace),
        Err(DeviceInfoError::UnsupportedObject)
    );
    let wrong_extension = XML.replace("urn:k461-dke-de:extension-1", "urn:other");
    assert_eq!(decode(&wrong_extension), Err(DeviceInfoError::InvalidField));
}

#[test]
fn requires_unique_scalar_gateway_fields_and_supported_firmware_shape() {
    let version = "<fw_version>lab-7.0</fw_version>";
    for changed in [
        XML.replace(version, ""),
        XML.replace(">LAB<", ">LA<"),
        XML.replace(">LAB<", ">LABS<"),
        XML.replace(version, "<fw_version> </fw_version>"),
        XML.replace(version, &version.repeat(2)),
        XML.replace(version, "<fw_version active=\"false\">lab-7.0</fw_version>"),
        XML.replace(version, "<fw_versions><fw_version><version>lab-7.0</version><active>false</active></fw_version></fw_versions>"),
        XML.replace(version, "<fw_version><version>lab-7.0</version></fw_version>"),
        XML.replace(version, "<fw_version>lab-7.0</fw_version><active>false</active>"),
        XML.replace("    <manufacturer>LAB</manufacturer>", ""),
        XML.replace("</attributes>", "</attributes><attributes/>"),
        XML.replace("lab-7.0", "lab-\n7"),
    ] {
        assert_eq!(decode(&changed), Err(DeviceInfoError::InvalidField));
    }
}

#[test]
fn refuses_dtd_processing_instructions_and_malformed_documents() {
    for changed in [
        XML.replace("<object ", "<!DOCTYPE object><object "),
        XML.replace("<object ", "<?fixture invalid?><object "),
        XML.replace("</attributes>", ""),
        XML.replace("lab-7.0", "&unknown;"),
        format!("{XML}{XML}"),
        XML.replace(
            "version=\"1.0\"?>",
            "version=\"1.0\" encoding=\"ISO-8859-1\"?>",
        ),
    ] {
        assert_eq!(decode(&changed), Err(DeviceInfoError::InvalidXml));
    }
    assert_eq!(
        decode_device_info(&[0xff], DEVICE),
        Err(DeviceInfoError::InvalidXml)
    );
}

#[test]
fn enforces_depth_and_size_even_in_skipped_component_inventory() {
    let nested = |extra| {
        XML.replace(
            "<component>",
            &format!("{}<component>", "<layer>".repeat(extra)),
        )
        .replace(
            "</component>",
            &format!("</component>{}", "</layer>".repeat(extra)),
        )
    };
    // object / attributes / components / component / manufacturer
    assert!(decode(&nested(MAX_XML_DEPTH - 5)).is_ok());
    assert_eq!(
        decode(&nested(MAX_XML_DEPTH - 4)),
        Err(DeviceInfoError::XmlTooDeep)
    );
    let mut padded = XML.to_owned();
    padded.push_str(&" ".repeat(MAX_XML_BYTES - XML.len()));
    assert!(decode(&padded).is_ok());
    padded.push(' ');
    assert_eq!(decode(&padded), Err(DeviceInfoError::XmlTooLarge));
}

#[test]
fn bounds_decoded_value_bytes_and_logical_device_labels() {
    assert!(decode(&XML.replace("lab-7.0", &"a".repeat(256))).is_ok());
    assert_eq!(
        decode(&XML.replace("lab-7.0", &"a".repeat(257))),
        Err(DeviceInfoError::InvalidField)
    );
    for id in ["a".repeat(63), "test-lab".into()] {
        let device = format!("{id}.sm");
        assert!(decode_device_info(XML.replace(DEVICE, &device).as_bytes(), &device).is_ok());
    }
    for id in [
        "a".repeat(64),
        "TEST".into(),
        "lab.other".into(),
        String::new(),
    ] {
        let device = format!("{id}.sm");
        assert_eq!(
            decode_device_info(XML.replace(DEVICE, &device).as_bytes(), &device),
            Err(DeviceInfoError::DeviceMismatch)
        );
    }
}
