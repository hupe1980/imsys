//! Offline qualification of the pinned WAN device-information example.
use crate::device_info_lab;
use gwa_core::device_info::{XML_MEDIA_TYPE, decode_device_info};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read as _},
    path::Path,
    process::ExitCode,
};

const MANIFEST: &str = include_str!("../../crates/gwa-core/tests/fixtures/device-info.json");
const HELP: &str = "\
Usage: xtask device-info offline OPENAPI.json
       xtask device-info review OPENAPI.json RECEIPT.json REVIEWED_SHA256
       xtask device-info lab [CASE.json]

offline   Read a local copy of the pinned WAN OpenAPI document.
review    Match an independently recorded receipt digest and reproduce the receipt.
lab       Check commissioning evidence locally. No listener is started.

Results are JSON. Exit 0 means passed, 1 failed, and 2 blocked.";
const RECEIPT_LIMIT: usize = 4096;

#[derive(Deserialize)]
struct Case<'a> {
    case: &'a str,
    operation: &'a str,
    edition: &'a str,
    source_bytes: usize,
    source_sha256: &'a str,
    path: &'a str,
    media_type: &'a str,
    example: &'a str,
    example_bytes: usize,
    example_sha256: &'a str,
    logical_device: &'a str,
    manufacturer: &'a str,
    firmware: &'a str,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Passed,
    Failed,
    Blocked,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
struct Receipt<'a> {
    version: u8,
    case: &'a str,
    operation: &'a str,
    build_sha256: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    profile_sha256: Option<&'a str>,
    origin: &'static str,
    outcome: Outcome,
    stage: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    example: Option<Example<'a>>,
}

#[derive(Serialize)]
struct Example<'a> {
    source_sha256: &'a str,
    example_sha256: &'a str,
    manufacturer: &'a str,
    firmware: &'a str,
}

pub(crate) fn digest(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

fn build_digest() -> io::Result<String> {
    let mut binary = File::open(std::env::current_exe()?)?;
    let mut hash = Sha256::new();
    let mut chunk = [0; 8192];
    loop {
        match binary.read(&mut chunk)? {
            0 => break,
            n => hash.update(&chunk[..n]),
        }
    }
    Ok(hex(&hash.finalize()))
}

impl<'a> Receipt<'a> {
    fn new(case: &'a Case<'a>, build: &'a str, profile: &'a str) -> Self {
        Self {
            version: 1,
            case: case.case,
            operation: case.operation,
            build_sha256: build,
            profile_sha256: Some(profile),
            origin: "unverified-input",
            outcome: Outcome::Failed,
            stage: "preflight",
            reason: None,
            example: None,
        }
    }

    fn reject(&mut self, outcome: Outcome, reason: &'static str) {
        self.outcome = outcome;
        self.reason = Some(reason);
        self.example = None;
    }

    fn bytes(&self) -> serde_json::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(self)?;
        bytes.push(b'\n');
        Ok(bytes)
    }
}

fn decode<'a>(case: &'a Case<'a>, receipt: &mut Receipt<'a>, document: &[u8]) {
    if document.len() != case.source_bytes || digest(document) != case.source_sha256 {
        receipt.reject(Outcome::Failed, "source-digest");
        return;
    }
    // A matching digest authenticates the entire document before JSON parsing.
    let Ok(api) = serde_json::from_slice::<Value>(document) else {
        receipt.reject(Outcome::Failed, "source-format");
        return;
    };
    let content = &api["paths"][case.path]["get"]["responses"]["200"]["content"];
    let xml = content[case.media_type]["examples"][case.example]["value"].as_str();
    if case.media_type != XML_MEDIA_TYPE || api["info"]["version"].as_str() != Some(case.edition) {
        receipt.reject(Outcome::Failed, "source-edition-or-media");
        return;
    }
    let Some(xml) = xml else {
        receipt.reject(Outcome::Failed, "source-example");
        return;
    };
    if xml.len() != case.example_bytes || digest(xml.as_bytes()) != case.example_sha256 {
        receipt.reject(Outcome::Failed, "example-digest");
        return;
    }
    receipt.origin = "published-example";
    receipt.stage = "device-info";
    let info = match decode_device_info(xml.as_bytes(), case.logical_device) {
        Ok(info) => info,
        Err(error) => {
            receipt.reject(Outcome::Failed, error.code());
            return;
        }
    };
    if info.manufacturer != case.manufacturer || info.firmware != case.firmware {
        receipt.reject(Outcome::Failed, "unexpected-device-info");
        return;
    }
    receipt.stage = "complete";
    receipt.outcome = Outcome::Passed;
    receipt.example = Some(Example {
        source_sha256: case.source_sha256,
        example_sha256: case.example_sha256,
        manufacturer: case.manufacturer,
        firmware: case.firmware,
    });
}

fn offline<'a>(case: &'a Case<'a>, receipt: &mut Receipt<'a>, source: &Path) {
    match device_info_lab::read_local(source, case.source_bytes) {
        Ok(document) => decode(case, receipt, &document),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            receipt.reject(Outcome::Blocked, "source-unavailable");
        }
        Err(_) => receipt.reject(Outcome::Failed, "source-input"),
    }
}

// Never deserialize or echo a supplied receipt. Publication requires the exact
// bytes produced by this build and reviewed through a separate evidence index.
fn verify_receipt(receipt: &Receipt<'_>, saved: &[u8], reviewed: &str) -> bool {
    matches!(receipt.outcome, Outcome::Passed)
        && digest(saved) == reviewed
        && receipt.bytes().is_ok_and(|expected| expected == saved)
}

pub(super) fn run(arguments: impl Iterator<Item = OsString>) -> xtask::Result<ExitCode> {
    let args: Vec<_> = arguments.take(5).collect();
    let (command, paths) = args.split_first().ok_or(HELP)?;
    let command = command.to_str().ok_or(HELP)?;
    match (command, paths.len()) {
        ("--help" | "-h", 0) => {
            println!("{HELP}");
            return Ok(ExitCode::SUCCESS);
        }
        ("offline", 1) | ("review", 3) | ("lab", 0 | 1) => {}
        _ => return Err(HELP.into()),
    }
    let case: Case<'_> = serde_json::from_str(MANIFEST)?;
    let build = build_digest().map_err(|_| "unable to identify the verifier build")?;
    let profile = digest(MANIFEST.as_bytes());
    let mut receipt = Receipt::new(&case, &build, &profile);
    match command {
        "lab" => {
            receipt.case = "management-device-info-lab";
            receipt.profile_sha256 = None;
            receipt.origin = "lab-preflight";
            match device_info_lab::check(paths.first().map(Path::new)) {
                Ok(reason) => receipt.reject(Outcome::Blocked, reason),
                Err(reason) => receipt.reject(Outcome::Failed, reason),
            }
        }
        "offline" => offline(&case, &mut receipt, Path::new(&paths[0])),
        "review" => {
            offline(&case, &mut receipt, Path::new(&paths[0]));
            if matches!(receipt.outcome, Outcome::Passed) {
                let saved = device_info_lab::read_local(Path::new(&paths[1]), RECEIPT_LIMIT);
                if !saved.is_ok_and(|saved| {
                    paths[2]
                        .to_str()
                        .is_some_and(|reviewed| verify_receipt(&receipt, &saved, reviewed))
                }) {
                    receipt.origin = "receipt-review";
                    receipt.stage = "preflight";
                    receipt.reject(Outcome::Failed, "receipt-mismatch");
                }
            }
        }
        _ => unreachable!("validated command"),
    }
    io::Write::write_all(&mut io::stdout().lock(), &receipt.bytes()?)?;
    Ok(match receipt.outcome {
        Outcome::Passed => ExitCode::SUCCESS,
        Outcome::Failed => ExitCode::FAILURE,
        Outcome::Blocked => ExitCode::from(2),
    })
}

#[cfg(test)]
mod tests;
