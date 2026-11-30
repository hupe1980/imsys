//! The `events` section of the trusted provisioning policy.
//!
//! ```json
//! "events": {
//!   "source": "https://gwa.example/tenants/lab/imsys",
//!   "inbound": "127.0.0.1:8471",
//!   "senders": [{ "name": "esales", "keys": ["keys/esales.whsec"] }],
//!   "subscribers": [{ "name": "meterstore", "url": "https://meterstore.example/events",
//!                     "key": "keys/meterstore.whsec" }]
//! }
//! ```
//!
//! Keys are Standard Webhooks `whsec_` secrets in files beside the policy. A
//! sender may list two keys during rotation. Subscribers are the only places the
//! desk ever posts to (SR-004).
use crate::Result;
use serde::Deserialize;
use standardwebhooks::Webhook;
use std::{
    collections::BTreeSet,
    fmt, fs,
    io::Read,
    net::{IpAddr, SocketAddr},
    path::{Component, Path, PathBuf},
};
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Policy {
    source: String,
    #[serde(default)]
    inbound: Option<SocketAddr>,
    #[serde(default)]
    senders: Vec<SenderPolicy>,
    #[serde(default)]
    subscribers: Vec<SubscriberPolicy>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SenderPolicy {
    name: String,
    keys: Vec<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SubscriberPolicy {
    name: String,
    url: String,
    key: PathBuf,
    #[serde(default)]
    ca_file: Option<PathBuf>,
}

/// A Standard Webhooks key. Neither `Debug` nor any error shows its bytes.
#[derive(Clone)]
pub(crate) struct Key(Webhook);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key([redacted])")
    }
}

impl Key {
    /// Parse a `whsec_` secret of 24 to 64 decoded bytes, as the profile specifies.
    pub(crate) fn parse(value: &str) -> Result<Self> {
        const INVALID: &str = "expected whsec_ followed by a standard Base64 key of 24 to 64 bytes";
        let encoded = value.strip_prefix("whsec_").ok_or(INVALID)?;
        // Six bits per Base64 symbol: 24 bytes are 32 symbols, 64 bytes 86.
        if !(32..=88).contains(&encoded.len()) {
            return Err(INVALID.into());
        }
        let symbols = encoded.trim_end_matches('=').len();
        if !(32..=86).contains(&symbols) {
            return Err(INVALID.into());
        }
        Webhook::new(value).map(Self).map_err(|_| INVALID.into())
    }

    pub(crate) fn webhook(&self) -> &Webhook {
        &self.0
    }
}

#[derive(Debug)]
pub(crate) struct Sender {
    pub name: String,
    pub keys: Vec<Key>,
}

#[derive(Debug)]
pub(crate) struct Subscriber {
    pub name: String,
    pub url: Url,
    pub key: Key,
    pub ca: Option<Vec<u8>>,
}

#[derive(Debug)]
pub(crate) struct Events {
    pub source: String,
    pub inbound: Option<SocketAddr>,
    pub senders: Vec<Sender>,
    pub subscribers: Vec<Subscriber>,
}

fn check_name(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("event peer names must be 1–64 lowercase letters, digits or hyphens".into());
    }
    Ok(())
}

fn read_file(root: &Path, relative: &Path, limit: u64) -> Result<Vec<u8>> {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("event key and CA paths must be relative to the provisioning directory".into());
    }
    let path = root.join(relative).canonicalize()?;
    if !path.starts_with(root) || !path.is_file() {
        return Err("event key or CA file escapes the provisioning directory".into());
    }
    let mut data = Vec::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err("event key or CA file is too large".into());
    }
    Ok(data)
}

fn load_key(root: &Path, relative: &Path) -> Result<Key> {
    let data = read_file(root, relative, 256)?;
    let text = std::str::from_utf8(&data).map_err(|_| "event key file is not UTF-8")?;
    Key::parse(text.trim_end_matches(['\r', '\n']))
}

/// The desk posts only over HTTPS, or plain HTTP to a literal loopback address.
pub(crate) fn check_destination(url: &Url) -> Result<()> {
    let loopback = url
        .host_str()
        .map(|h| h.trim_start_matches('[').trim_end_matches(']'))
        .and_then(|h| h.parse::<IpAddr>().ok())
        .is_some_and(|ip| ip.is_loopback());
    match url.scheme() {
        "https" => {}
        "http" if loopback => {}
        _ => return Err("subscriber URLs must use HTTPS, or HTTP to a loopback address".into()),
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("subscriber URLs must not carry credentials or a fragment".into());
    }
    Ok(())
}

impl Events {
    pub(crate) fn resolve(policy: Policy, root: &Path) -> Result<Self> {
        let source =
            Url::parse(&policy.source).map_err(|_| "events.source must be an absolute URI")?;
        if policy.source.len() > 2048 || source.cannot_be_a_base() && source.scheme() != "urn" {
            return Err("events.source must be an absolute URI of at most 2048 bytes".into());
        }
        if let Some(address) = policy.inbound
            && (address.port() == 0 || !address.ip().is_loopback())
        {
            return Err(
                "events.inbound must be a literal loopback address with a nonzero port".into(),
            );
        }
        let mut names = BTreeSet::new();
        let mut senders = Vec::new();
        for sender in policy.senders {
            check_name(&sender.name)?;
            if !(1..=2).contains(&sender.keys.len()) {
                return Err("each event sender needs one key, or two while rotating".into());
            }
            if !names.insert(format!("sender:{}", sender.name)) {
                return Err("duplicate event sender".into());
            }
            senders.push(Sender {
                keys: sender
                    .keys
                    .iter()
                    .map(|k| load_key(root, k))
                    .collect::<Result<_>>()?,
                name: sender.name,
            });
        }
        if !senders.is_empty() && policy.inbound.is_none() {
            return Err("event senders need events.inbound".into());
        }
        let mut subscribers = Vec::new();
        for subscriber in policy.subscribers {
            check_name(&subscriber.name)?;
            if !names.insert(format!("subscriber:{}", subscriber.name)) {
                return Err("duplicate event subscriber".into());
            }
            let url = Url::parse(&subscriber.url).map_err(|_| "invalid subscriber URL")?;
            check_destination(&url)?;
            subscribers.push(Subscriber {
                key: load_key(root, &subscriber.key)?,
                ca: subscriber
                    .ca_file
                    .map(|p| read_file(root, &p, 65536))
                    .transpose()?,
                name: subscriber.name,
                url,
            });
        }
        Ok(Self {
            source: policy.source,
            inbound: policy.inbound,
            senders,
            subscribers,
        })
    }
}
