//! Trusted local commissioning inputs. The desk receives only committed inventory metadata.
use crate::Result;
use crate::store::{
    Store,
    inventory::{Intent, Preview, Receipt, Route},
};
use serde::{Deserialize, de::DeserializeOwned};
use smgw_wan::gwa::CommissionedGateway;
use smgw_wan::parse_recipient;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::OsString,
    fs,
    io::{self, Read},
    net::SocketAddr,
    path::{Component, Path, PathBuf},
};

const MANIFEST_LIMIT: u64 = 1024 * 1024;
const REVIEW_LIMIT: u64 = 4 * MANIFEST_LIMIT;
const POLICY_LIMIT: u64 = 16 * MANIFEST_LIMIT;
const MAX_ENTRIES: usize = 500;
const USAGE: &str = "usage: gwad inventory preview MANIFEST | apply REVIEW REQUEST_ID --reason TEXT | receipt REQUEST_ID";

fn read_json<T: DeserializeOwned>(path: &Path, limit: u64) -> Result<T> {
    if !fs::metadata(path)?.is_file() {
        return Err("expected a regular JSON file".into());
    }
    let mut data = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(format!("JSON input exceeds {limit} bytes").into());
    }
    Ok(serde_json::from_slice(&data)?)
}

fn check_address(address: SocketAddr) -> Result<()> {
    if address.port() == 0 || !address.ip().is_loopback() {
        return Err("expected a literal loopback address with a nonzero port".into());
    }
    Ok(())
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 128
        || name.trim() != name
        || name.chars().any(char::is_control)
    {
        return Err(
            "gateway names must be 1–128 bytes, trimmed and free of control characters".into(),
        );
    }
    Ok(())
}

fn check_handle(value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(
            "bundle handles must be 1–128 ASCII letters, digits, hyphens or underscores".into(),
        );
    }
    Ok(())
}

fn decode_pin(pin: &str) -> Result<[u8; 32]> {
    if pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected a 64-digit SHA-256 peer fingerprint".into());
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&pin[2 * i..2 * i + 2], 16)?;
    }
    Ok(bytes)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    listeners: Vec<SocketAddr>,
    bundles: Vec<Binding>,
    #[serde(default)]
    events: Option<crate::events::config::Policy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    recipient: String,
    handle: String,
    path: PathBuf,
    pin: String,
}

struct Bundle {
    path: PathBuf,
    pin: [u8; 32],
    pin_hex: String,
}

pub struct Provisioning {
    pub listeners: BTreeSet<SocketAddr>,
    root: PathBuf,
    bundles: BTreeMap<([u8; 9], String), Bundle>,
    pub events: Option<crate::events::config::Events>,
}

impl Provisioning {
    pub fn load() -> Result<Self> {
        let path = env::var_os("GWAD_PROVISIONING")
            .ok_or("set GWAD_PROVISIONING to the service-owned policy JSON file")?;
        Self::from_file(Path::new(&path))
    }

    fn from_file(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        let policy: PolicyFile = read_json(&path, POLICY_LIMIT)?;
        let mut listeners = BTreeSet::new();
        for address in policy.listeners {
            check_address(address)?;
            if !listeners.insert(address) {
                return Err("duplicate provisioned callback listener".into());
            }
        }
        let mut bundles = BTreeMap::new();
        for binding in policy.bundles {
            let recipient = parse_recipient(&binding.recipient)?;
            check_handle(&binding.handle)?;
            if binding.path.as_os_str().is_empty()
                || binding
                    .path
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
            {
                return Err("bundle path must be relative to the provisioning directory".into());
            }
            let bundle = Bundle {
                path: binding.path,
                pin: decode_pin(&binding.pin)?,
                pin_hex: binding.pin.to_ascii_lowercase(),
            };
            if bundles
                .insert((recipient, binding.handle), bundle)
                .is_some()
            {
                return Err("duplicate provisioned recipient and handle".into());
            }
        }
        let root: PathBuf = path.parent().ok_or("missing policy directory")?.into();
        let events = policy
            .events
            .map(|events| crate::events::config::Events::resolve(events, &root))
            .transpose()?;
        Ok(Self {
            root,
            listeners,
            bundles,
            events,
        })
    }

    fn binding(&self, recipient: [u8; 9], handle: &str) -> Result<&Bundle> {
        self.bundles
            .get(&(recipient, handle.to_owned()))
            .ok_or_else(|| "no provisioned bundle for this recipient and handle".into())
    }

    pub fn gateway(
        &self,
        recipient: [u8; 9],
        handle: &str,
        pin: [u8; 32],
    ) -> Result<CommissionedGateway> {
        let bundle = self.binding(recipient, handle)?;
        if bundle.pin != pin {
            return Err("provisioned peer fingerprint differs from the reviewed target".into());
        }
        let dir = self.root.join(&bundle.path).canonicalize()?;
        if !dir.starts_with(&self.root) || !dir.is_dir() {
            return Err("bundle escapes the service provisioning directory".into());
        }
        for file in [
            "tls.chain.pem",
            "tls.key.pem",
            "root.pem",
            "peer.chain.pem",
            "wakeup.key.pem",
        ] {
            let material = dir.join(file).canonicalize()?;
            if !material.starts_with(&dir) {
                return Err("credential file escapes its provisioned bundle".into());
            }
        }
        let gateway = CommissionedGateway::load(&dir, recipient)?;
        if gateway.peer_fingerprint() != pin {
            return Err(
                "bundle certificate does not match the provisioned peer fingerprint".into(),
            );
        }
        Ok(gateway)
    }

    fn admit(&self, entry: ManifestEntry) -> Result<Intent> {
        let (recipient, route) = match entry {
            ManifestEntry::Retire { recipient } => {
                parse_recipient(&recipient)?;
                (recipient, None)
            }
            ManifestEntry::Upsert {
                recipient,
                name,
                bundle,
                callback,
                wakeup,
            } => {
                check_name(&name)?;
                check_handle(&bundle)?;
                check_address(wakeup)?;
                if !self.listeners.contains(&callback) {
                    return Err("callback listener is not provisioned; update the policy and restart the desk".into());
                }
                let id = parse_recipient(&recipient)?;
                let binding = self.binding(id, &bundle)?;
                self.gateway(id, &bundle, binding.pin)?;
                (
                    recipient,
                    Some(Route {
                        name,
                        bundle,
                        callback,
                        wakeup,
                        pin: binding.pin_hex.clone(),
                    }),
                )
            }
        };
        Ok(Intent {
            recipient: recipient.to_ascii_lowercase(),
            route,
        })
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum ManifestEntry {
    Upsert {
        recipient: String,
        name: String,
        bundle: String,
        callback: SocketAddr,
        wakeup: SocketAddr,
    },
    Retire {
        recipient: String,
    },
}

fn validate_batch_size(count: usize) -> Result<()> {
    if !(1..=MAX_ENTRIES).contains(&count) {
        return Err("commissioning requires 1–500 entries".into());
    }
    Ok(())
}

fn intents(policy: &Provisioning, entries: Vec<ManifestEntry>) -> Result<Vec<Intent>> {
    validate_batch_size(entries.len())?;
    let mut unique = BTreeSet::new();
    let mut intents = Vec::with_capacity(entries.len());
    for (i, entry) in entries.into_iter().enumerate() {
        let intent = policy
            .admit(entry)
            .map_err(|e| format!("entry {}: {e}", i + 1))?;
        if !unique.insert(intent.recipient.clone()) {
            return Err(format!("duplicate recipient {}", intent.recipient).into());
        }
        intents.push(intent);
    }
    Ok(intents)
}

async fn apply(store: &mut Store, review: Preview, key: &str, reason: &str) -> Result<Receipt> {
    validate_batch_size(review.changes.len())?;
    review.verify()?;
    if let Some(receipt) = store.inventory_receipt(key).await? {
        if receipt.digest != review.digest || receipt.reason != reason {
            return Err("request ID already used with different reviewed content or reason".into());
        }
        return Ok(receipt);
    }
    let mut entries = Vec::with_capacity(review.changes.len());
    for change in &review.changes {
        let after = &change.after;
        let entry = if after.active {
            ManifestEntry::Upsert {
                recipient: change.recipient.clone(),
                name: after.route.name.clone(),
                bundle: after.route.bundle.clone(),
                callback: after.route.callback,
                wakeup: after.route.wakeup,
            }
        } else {
            ManifestEntry::Retire {
                recipient: change.recipient.clone(),
            }
        };
        entries.push(entry);
    }
    let validated = intents(&Provisioning::load()?, entries)?;
    store
        .apply_inventory(&validated, &review, key, reason)
        .await
}

pub async fn command(args: &[OsString]) -> Result<()> {
    let mut store = Store::open().await?;
    let stdout = io::stdout();
    match args {
        [cmd, manifest] if cmd == "preview" => {
            let entries = read_json(Path::new(manifest), MANIFEST_LIMIT)?;
            let validated = intents(&Provisioning::load()?, entries)?;
            let review = store.preview_inventory(&validated).await?;
            serde_json::to_writer_pretty(stdout.lock(), &review)?;
        }
        [cmd, file, id, flag, reason] if cmd == "apply" && flag == "--reason" => {
            let review = read_json(Path::new(file), REVIEW_LIMIT)?;
            let receipt = apply(
                &mut store,
                review,
                id.to_str().ok_or("invalid request ID")?,
                reason.to_str().ok_or("invalid reason")?,
            )
            .await?;
            serde_json::to_writer_pretty(stdout.lock(), &receipt)?;
        }
        [cmd, id] if cmd == "receipt" => {
            let receipt = store
                .inventory_receipt(id.to_str().ok_or("invalid request ID")?)
                .await?
                .ok_or("unknown commissioning request ID")?;
            serde_json::to_writer_pretty(stdout.lock(), &receipt)?;
        }
        _ => return Err(USAGE.into()),
    }
    println!();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0e5453540000000001";

    fn empty_policy() -> Provisioning {
        Provisioning {
            listeners: BTreeSet::new(),
            bundles: BTreeMap::new(),
            root: PathBuf::new(),
            events: None,
        }
    }

    #[test]
    fn manifest_accepts_only_explicit_operations_and_canonical_unique_ids() {
        for row in [
            json!({"op":"delete","recipient":ID}),
            json!({"op":"retire","recipient":ID,"pin":"unused"}),
            json!({"op":"upsert","recipient":ID,"name":"A","callback":"127.0.0.1:12","wakeup":"127.0.0.1:13"}),
        ] {
            assert!(serde_json::from_value::<ManifestEntry>(row).is_err());
        }
        let rows = serde_json::from_value(json!([
            {"op":"retire","recipient":ID.to_ascii_uppercase()},
            {"op":"retire","recipient":ID}
        ]))
        .unwrap();
        assert!(intents(&empty_policy(), rows).is_err());
        assert!(validate_batch_size(0).is_err());
        assert!(validate_batch_size(500).is_ok());
        assert!(validate_batch_size(501).is_err());
    }

    #[test]
    fn rejects_unprovisioned_handles_and_destinations() {
        let row = json!({"op":"upsert","recipient":ID,"name":"A","bundle":"A","callback":"127.0.0.1:1000","wakeup":"127.0.0.1:1001"});
        let mut policy = empty_policy();
        assert!(
            policy
                .admit(serde_json::from_value(row.clone()).unwrap())
                .is_err()
        );
        policy.listeners.insert("127.0.0.1:1000".parse().unwrap());
        assert!(policy.admit(serde_json::from_value(row).unwrap()).is_err());
        assert!(check_address("127.0.0.1:0".parse().unwrap()).is_err());
        assert!(check_address("192.0.2.1:1000".parse().unwrap()).is_err());
        assert!(check_handle("../a").is_err());
        assert!(check_name("a\nb").is_err());
        assert!(decode_pin(&"f".repeat(63)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn bounded_input_and_contained_credentials() {
        use std::os::unix::fs::symlink;
        let dir = env::temp_dir().join(format!("imsys-commission-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let policy_dir = dir.join("policy");
        fs::create_dir(&policy_dir).unwrap();
        let policy_path = policy_dir.join("policy.json");
        let bundle_dir = policy_dir.join("bundle");
        fs::create_dir(&bundle_dir).unwrap();
        let outside = dir.join("outside");
        fs::write(&outside, "outside").unwrap();
        let source = json!({"listeners":["127.0.0.1:1000"],"bundles":[{"recipient":ID,"handle":"unit","path":"bundle","pin":"00".repeat(32)}]});
        fs::write(&policy_path, source.to_string()).unwrap();
        let policy = Provisioning::from_file(&policy_path).unwrap();
        symlink(&outside, bundle_dir.join("tls.chain.pem")).unwrap();
        let err = policy
            .gateway(parse_recipient(ID).unwrap(), "unit", [0; 32])
            .err()
            .unwrap();
        assert!(err.to_string().contains("escapes"));
        let too_big = dir.join("large.json");
        fs::File::create(&too_big)
            .unwrap()
            .set_len(MANIFEST_LIMIT + 1)
            .unwrap();
        let err = read_json::<Vec<ManifestEntry>>(&too_big, MANIFEST_LIMIT)
            .err()
            .unwrap();
        assert!(err.to_string().contains("exceeds"));
        fs::remove_dir_all(dir).unwrap();
    }
}
