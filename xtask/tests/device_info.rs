use serde_json::Value;
use std::{ffi::OsStr, process::Command};

fn invoke(args: &[&OsStr], status: i32) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_xtask"))
        .arg("device-info")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(status));
    assert!(result.stderr.is_empty());
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(!text.contains("PRIVATE-MARKER"));
    serde_json::from_str(&text).unwrap()
}

#[test]
fn command_distinguishes_blocked_from_failed_without_disclosing_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("PRIVATE-MARKER");
    let offline = [OsStr::new("offline"), path.as_os_str()];
    let blocked = invoke(&offline, 2);
    assert_eq!(blocked["stage"], "preflight");
    assert_eq!(blocked["reason"], "source-unavailable");

    std::fs::write(&path, b"PRIVATE-MARKER").unwrap();
    let failed = invoke(&offline, 1);
    assert_eq!(failed["outcome"], "failed");
    assert_eq!(failed["reason"], "source-digest");
    assert_eq!(failed["origin"], "unverified-input");
    assert!(failed.get("firmware").is_none());

    let lab = invoke(&[OsStr::new("lab")], 2);
    assert_eq!(lab["origin"], "lab-preflight");
    assert_eq!(lab["outcome"], "blocked");
    assert_ne!(lab["case"], failed["case"]);
    assert!(lab.get("profile_sha256").is_none());
    assert!(lab.get("source_sha256").is_none());
    let invalid = invoke(&[OsStr::new("lab"), path.as_os_str()], 1);
    assert_eq!(invalid["origin"], "lab-preflight");
    assert_eq!(invalid["outcome"], "failed");
}
