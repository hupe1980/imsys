//! The EMT console: the deliveries received, with their exact values.
use axum::{Json, Router, extract::State, routing::get};
use serde_json::{Value, json};
use smgw_wan::{
    emt::{Delivery, Refused},
    format_recipient,
};
use std::{
    collections::{HashSet, VecDeque},
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

/// Deliveries shown on the console; older ones drop off.
const SHOWN: usize = 32;
/// Content digests remembered to recognize a repeated or re-sealed delivery (SR-003).
const REMEMBERED: usize = 4096;

pub struct Store {
    config: Value,
    deliveries: VecDeque<Value>,
    digests: HashSet<[u8; 32]>,
    order: VecDeque<[u8; 32]>,
    refused: VecDeque<Value>,
}
pub type Shared = Arc<Mutex<Store>>;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Store {
    pub fn new(recipient: [u8; 9], listen: SocketAddr) -> Shared {
        Arc::new(Mutex::new(Self {
            config: json!({"gateway": format_recipient(&recipient), "listen": listen}),
            deliveries: VecDeque::new(),
            digests: HashSet::new(),
            order: VecDeque::new(),
            refused: VecDeque::new(),
        }))
    }

    /// Keep a delivery once. `false` means the same content arrived before; the
    /// kept delivery then counts the repeat.
    pub fn receive(&mut self, delivery: &Delivery) -> bool {
        let digest = hex(&delivery.digest);
        if !self.digests.insert(delivery.digest) {
            if let Some(kept) = self.deliveries.iter_mut().find(|d| d["digest"] == digest) {
                kept["repeats"] = json!(kept["repeats"].as_u64().unwrap_or(0) + 1);
                kept["repeated"] = json!(now());
            }
            return false;
        }
        self.order.push_back(delivery.digest);
        if self.order.len() > REMEMBERED
            && let Some(old) = self.order.pop_front()
        {
            self.digests.remove(&old);
        }
        let export = &delivery.export;
        let records: Vec<_> = export
            .records
            .iter()
            .map(|r| {
                json!({"utc": r.reference_utc, "coefficient": r.coefficient.to_string(),
                       "scale": r.scale, "status": r.meter_status})
            })
            .collect();
        self.deliveries.push_front(json!({
            "received": now(),
            "gateway": format_recipient(&delivery.gateway),
            "window": export.window.first(),
            "digest": digest,
            "records": records,
            "repeats": 0,
        }));
        self.deliveries.truncate(SHOWN);
        true
    }

    pub fn refuse(&mut self, reason: Refused) {
        self.refused
            .push_front(json!({"utc": now(), "reason": reason.code()}));
        self.refused.truncate(SHOWN);
    }
}

pub fn routes(state: Shared) -> Router {
    Router::new().route("/emt", get(snapshot)).with_state(state)
}

async fn snapshot(State(state): State<Shared>) -> Json<Value> {
    let s = state.lock().unwrap();
    Json(json!({"config": s.config, "deliveries": s.deliveries, "refused": s.refused}))
}
