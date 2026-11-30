//! Offline inventory of the evidence needed for a commissioned MANAGEMENT read.

use serde::Deserialize;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Case {
    version: u32,
    peer_inventory: Option<Evidence>,
    ics: Option<Evidence>,
    object_schema: Option<Evidence>,
    pki_policy: Option<Evidence>,
    revocation_data: Option<Evidence>,
    protected_vector: Option<Evidence>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    file: String,
    sha256: String,
}

/// Read only regular files and keep the bound even if the file grows after open.
pub(crate) fn read_local(path: &Path, max_bytes: usize) -> io::Result<Vec<u8>> {
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        File::from(open(
            path,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?)
    };
    #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
    let file = {
        if !std::fs::symlink_metadata(path)?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        File::open(path)?
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > max_bytes as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

// All returned codes are public constants. A digest match establishes only that
// the supplied file matches its inventory entry. Policy and CMS need separate verification.
pub(crate) fn check(path: Option<&Path>) -> Result<&'static str, &'static str> {
    let Some(path) = path else {
        return Ok("case-required");
    };
    let bytes = read_local(path, 16 * 1024).map_err(|_| "case-unreadable")?;
    let case: Case = serde_json::from_slice(&bytes).map_err(|_| "invalid-case")?;
    if case.version != 1 {
        return Err("unsupported-case-version");
    }

    let dir = path.parent().ok_or("invalid-case")?;
    let mut missing = None;
    for (entry, absent, limit) in [
        (case.peer_inventory, "peer-inventory-required", 1024 * 1024),
        (case.ics, "ics-required", 16 * 1024 * 1024),
        (
            case.object_schema,
            "object-schema-required",
            16 * 1024 * 1024,
        ),
        (case.pki_policy, "pki-policy-required", 16 * 1024 * 1024),
        (
            case.revocation_data,
            "revocation-data-required",
            16 * 1024 * 1024,
        ),
        (
            case.protected_vector,
            "protected-vector-required",
            1024 * 1024,
        ),
    ] {
        let Some(entry) = entry else {
            missing.get_or_insert(absent);
            continue;
        };
        let name = Path::new(&entry.file);
        if !matches!(name.components().next(), Some(Component::Normal(_)))
            || name.file_name() != Some(name.as_os_str())
            || entry.sha256.len() != 64
            || !entry
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("invalid-evidence-reference");
        }
        let content = match read_local(&dir.join(name), limit) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                missing.get_or_insert(absent);
                continue;
            }
            other => other.map_err(|_| "evidence-unreadable")?,
        };
        if content.is_empty() {
            return Err("evidence-empty");
        }
        let digest = crate::device_info::digest(&content);
        if digest != entry.sha256 {
            return Err("evidence-digest-mismatch");
        }
    }
    Ok(missing.unwrap_or("cms-profile-unqualified"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn missing_and_changed_material_have_different_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("case.json");
        let document = b"private independent lab evidence";
        let digest = crate::device_info::digest(document);
        let evidence = json!({"file":"private.bin","sha256":digest});
        let mut case = json!({"version":1, "peer_inventory":evidence, "ics":evidence,
            "object_schema":evidence, "pki_policy":evidence, "revocation_data":evidence, "protected_vector":evidence});
        let save = |case: &serde_json::Value| fs::write(&path, case.to_string()).unwrap();
        save(&case);
        assert_eq!(check(None), Ok("case-required"));
        assert_eq!(check(Some(&path)), Ok("peer-inventory-required"));
        fs::write(dir.path().join("private.bin"), document).unwrap();
        assert_eq!(check(Some(&path)), Ok("cms-profile-unqualified"));
        case.as_object_mut().unwrap().remove("ics");
        save(&case);
        assert_eq!(check(Some(&path)), Ok("ics-required"));
        fs::write(dir.path().join("private.bin"), b"changed material").unwrap();
        assert_eq!(check(Some(&path)), Err("evidence-digest-mismatch"));
        case["peer_inventory"]["file"] = json!("../private.bin");
        save(&case);
        assert_eq!(check(Some(&path)), Err("invalid-evidence-reference"));
    }

    #[test]
    fn reads_regular_files_only_and_accepts_exact_limit() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("input");
        fs::write(&file, [1, 2, 3]).unwrap();
        assert_eq!(read_local(&file, 3).unwrap(), [1, 2, 3]);
        assert!(read_local(&file, 2).is_err());
        assert!(read_local(dir.path(), 4096).is_err());
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert!(read_local(&link, 3).is_err());
        }
    }
}
