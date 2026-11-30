use super::*;
use serde_json::json;

const XML: &str = include_str!("../../../crates/gwa-core/tests/fixtures/device-info-synthetic.xml");

fn document(case: &Case<'_>) -> Value {
    json!({
        "info": {"version": case.edition},
        "paths": {(case.path): {"get": {"responses": {"200": {"content": {
            (XML_MEDIA_TYPE): {"examples": {(case.example): {"value": XML}}}
        }}}}}}
    })
}

#[test]
fn review_requires_independent_digest_and_exact_reproduction() {
    let mut case: Case<'_> = serde_json::from_str(MANIFEST).unwrap();
    let document = serde_json::to_vec(&document(&case)).unwrap();
    let source_pin = digest(&document);
    let xml_pin = digest(XML.as_bytes());
    case.source_sha256 = &source_pin;
    case.source_bytes = document.len();
    case.example_sha256 = &xml_pin;
    case.example_bytes = XML.len();
    case.logical_device = "elab0100000001.sm";
    case.manufacturer = "LAB";
    case.firmware = "lab-7.0";

    let mut receipt = Receipt::new(&case, "test-build", "test-profile");
    decode(&case, &mut receipt, &document);
    let saved = receipt.bytes().unwrap();
    let reviewed = digest(&saved);
    assert!(verify_receipt(&receipt, &saved, &reviewed));
    let mut json: Value = serde_json::from_slice(&saved).unwrap();
    assert_eq!(json["origin"], "published-example");
    assert_eq!(json["manufacturer"], "LAB");
    assert_eq!(json["firmware"], "lab-7.0");
    assert!(
        !std::str::from_utf8(&saved)
            .unwrap()
            .contains("elab0100000001")
    );
    assert!(!verify_receipt(&receipt, &saved, &source_pin));
    json["origin"] = "independent-peer".into();
    let altered = serde_json::to_vec(&json).unwrap();
    assert!(!verify_receipt(&receipt, &altered, &reviewed));
    assert!(!verify_receipt(&receipt, &altered, &digest(&altered)));

    let mut later = Receipt::new(&case, "other-build", "test-profile");
    decode(&case, &mut later, &document);
    assert!(!verify_receipt(&later, &saved, &reviewed));
}

#[test]
fn extraction_rejects_substitution_at_each_boundary() {
    let mut case: Case<'_> = serde_json::from_str(MANIFEST).unwrap();
    let mut api = document(&case);
    api["info"]["version"] = "different edition".into();
    let document = serde_json::to_vec(&api).unwrap();
    let source_pin = digest(&document);
    let mut receipt = Receipt::new(&case, "build", "profile");
    decode(&case, &mut receipt, &document);
    assert_eq!(receipt.reason, Some("source-digest"));

    case.source_bytes = document.len();
    case.source_sha256 = &source_pin;
    let mut receipt = Receipt::new(&case, "build", "profile");
    decode(&case, &mut receipt, &document);
    assert_eq!(receipt.reason, Some("source-edition-or-media"));
    case.edition = "different edition";
    let mut receipt = Receipt::new(&case, "build", "profile");
    decode(&case, &mut receipt, &document);
    assert_eq!(receipt.reason, Some("example-digest"));
    assert_eq!(receipt.origin, "unverified-input");

    let xml_pin = digest(XML.as_bytes());
    case.example_sha256 = &xml_pin;
    case.example_bytes = XML.len();
    let mut receipt = Receipt::new(&case, "build", "profile");
    decode(&case, &mut receipt, &document);
    assert_eq!(receipt.stage, "device-info");
    assert_eq!(receipt.reason, Some("device-mismatch"));

    case.logical_device = "elab0100000001.sm";
    let mut receipt = Receipt::new(&case, "build", "profile");
    decode(&case, &mut receipt, &document);
    assert_eq!(receipt.reason, Some("unexpected-device-info"));
    assert!(receipt.example.is_none());
}
