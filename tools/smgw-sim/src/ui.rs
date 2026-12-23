use crate::state::{Device, Event, State as Gateway};
use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use smgw_lmn::simulator::Protocol;
use smgw_wan::Record;
use std::{
    collections::VecDeque,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Monitor {
    paused: bool,
    phase: &'static str,
    records: Vec<Value>,
    window: Option<i64>,
    events: VecDeque<Value>,
    config: Value,
    pub gateway: Gateway,
}
pub type Shared = Arc<Mutex<Monitor>>;

impl Monitor {
    pub fn new(
        recipient: [u8; 9],
        udp: SocketAddr,
        callback: SocketAddr,
        meter: SocketAddr,
        protocol: Protocol,
        emt: SocketAddr,
    ) -> Shared {
        let gateway = Gateway::new(&recipient);
        let recipient = recipient
            .iter()
            .map(|n| format!("{n:02x}"))
            .collect::<String>();
        let mut monitor = Self {
            paused: false,
            phase: "Waiting for wake-up",
            records: vec![],
            window: None,
            events: VecDeque::new(),
            config: json!({"recipient":recipient,"udp":udp,"callback":callback,"meter":meter,"protocol":protocol.name(),"emt":emt}),
            gateway,
        };
        monitor.event("Gateway listening");
        Arc::new(Mutex::new(monitor))
    }
    pub fn paused(&self) -> bool {
        self.paused
    }
    pub fn phase(&mut self, value: &'static str) {
        self.phase = value;
        self.event(value);
    }
    pub fn event(&mut self, message: &str) {
        if self.events.len() == 32 {
            self.events.pop_back();
        }
        self.events.push_front(json!({"utc":SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),"message":message}));
    }
    /// A console event that the gateway's system log records too.
    pub fn logged(&mut self, message: &str, event: Event) {
        self.event(message);
        self.gateway.record(event);
    }
    pub fn capture(&mut self, first: i64, rows: &[Record]) {
        self.window = Some(first);
        self.records=rows.iter().map(|r|json!({"utc":r.reference_utc,"coefficient":r.coefficient.to_string(),"scale":r.scale})).collect();
    }
}
pub fn routes(state: Shared) -> Router {
    Router::new()
        .route("/gateway", get(snapshot))
        .route("/gateway/reception", post(reception))
        .route("/gateway/clock", post(clock))
        .route("/gateway/device", post(device))
        .with_state(state)
}
async fn snapshot(State(state): State<Shared>) -> Json<Value> {
    let m = state.lock().unwrap();
    Json(
        json!({"config":m.config,"paused":m.paused,"phase":m.phase,"events":m.events,"records":m.records,"window":m.window,"clock_valid":m.gateway.clock_valid(),"device":m.gateway.device_answer,"limit":m.gateway.active_limit()}),
    )
}

#[derive(Deserialize)]
struct DeviceAnswer {
    device: Device,
}
async fn device(State(state): State<Shared>, Json(input): Json<DeviceAnswer>) -> Json<Value> {
    let mut m = state.lock().unwrap();
    if m.gateway.device_answer != input.device {
        m.gateway.device_answer = input.device;
        m.event(match input.device {
            Device::Confirms => "Device confirms limits",
            Device::Refuses => "Device refuses limits",
            Device::Silent => "Device stopped answering",
        });
    }
    Json(json!({"device":m.gateway.device_answer}))
}

#[derive(Deserialize)]
struct Reception {
    paused: bool,
}
async fn reception(State(state): State<Shared>, Json(input): Json<Reception>) -> Json<Value> {
    let mut m = state.lock().unwrap();
    if m.paused != input.paused {
        m.paused = input.paused;
        m.event(if input.paused {
            "Wake-up reception paused"
        } else {
            "Wake-up reception resumed"
        });
    }
    Json(json!({"paused":m.paused}))
}

#[derive(Deserialize)]
struct Clock {
    valid: bool,
}
async fn clock(State(state): State<Shared>, Json(input): Json<Clock>) -> Json<Value> {
    let mut m = state.lock().unwrap();
    if m.gateway.clock_valid() != input.valid {
        m.gateway.set_clock(input.valid);
        m.event(if input.valid {
            "Clock synchronized"
        } else {
            "Clock lost its synchronization"
        });
    }
    Json(json!({"clock_valid":m.gateway.clock_valid()}))
}
