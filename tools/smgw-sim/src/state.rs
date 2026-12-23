//! What the simulated gateway reports about itself over the WAN-API.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use smgw_wan::{
    control::{ANSWERED, Limit, SENT, VENDOR},
    device_info::DeviceInfo,
    encode,
    state::{
        FirmwareUpdate, IdentifiedMeter, Log, LogEntry, MAX_LOG_ENTRIES, Meters, Object,
        SecurityModule, TimeSync, WmbusAddress,
    },
};
use std::collections::VecDeque;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Events of the lab vendor `TST`, as the system log numbers them.
#[derive(Clone, Copy)]
pub enum Event {
    Started = 1,
    MeterUnavailable = 2,
    OrderRefused = 3,
    ClockInvalid = 4,
    ClockRestored = 5,
    WakeUpRejected = 6,
}

/// How the controllable device behind the gateway answers a limit.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    #[default]
    Confirms,
    Refuses,
    Silent,
}

/// The device's SHIP-ID, as the evidence entries name it.
const SHIP_ID: &str = "imsys-sim-heat-pump";

/// Records the ring keeps; older ones are overwritten, as on a gateway.
const RING: usize = 256;

pub struct State {
    device: String,
    serial: u32,
    clock_valid: bool,
    last_sync: String,
    next: u64,
    log: VecDeque<LogEntry>,
    pub device_answer: Device,
    /// The limit the device confirmed last, and until when it holds.
    limit: Option<(Limit, Option<i64>)>,
}

fn now() -> String {
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0)
        .unwrap_or(now)
        .format(&Rfc3339)
        .expect("the current time is RFC 3339")
}

impl State {
    pub fn new(recipient: &[u8; 9]) -> Self {
        let mut state = Self {
            device: smgw_wan::logical_device(recipient),
            serial: u32::from_be_bytes([recipient[5], recipient[6], recipient[7], recipient[8]]),
            clock_valid: true,
            last_sync: now(),
            next: 1,
            log: VecDeque::new(),
            device_answer: Device::default(),
            limit: None,
        };
        state.record(Event::Started);
        state
    }

    pub fn record(&mut self, event: Event) {
        self.append("TST", event as u32, 0, Vec::new());
    }

    /// Pass a limit to the device and log what happened, as the BSI's note on
    /// control evidence has it (BSI.12020, BSI.12021).
    pub fn limit(&mut self, limit: Limit) {
        let power = limit.logged_watts().map(|watts| watts.to_string());
        let arguments: Vec<_> = [SHIP_ID.to_owned()].into_iter().chain(power).collect();
        self.append(VENDOR, SENT, 0, arguments.clone());
        match self.device_answer {
            Device::Confirms => {
                self.append(VENDOR, ANSWERED, 0, arguments);
                let until =
                    |seconds| OffsetDateTime::now_utc().unix_timestamp() + i64::from(seconds);
                self.limit = Some((limit, limit.cap.map(|cap| until(cap.seconds))));
            }
            Device::Refuses => {
                let reason = "overridden at the device".to_owned();
                self.append(VENDOR, ANSWERED, 1, vec![SHIP_ID.to_owned(), reason]);
            }
            Device::Silent => {}
        }
    }

    /// The limit in force, for the console.
    pub fn active_limit(&self) -> Option<Value> {
        let (limit, until) = self.limit?;
        let (cap, until) = limit.cap.zip(until)?;
        (OffsetDateTime::now_utc().unix_timestamp() < until).then(
            || json!({"direction": limit.direction.as_str(), "watts": cap.watts, "until": until}),
        )
    }

    fn append(&mut self, vendor: &str, event: u32, sub_event: u32, arguments: Vec<String>) {
        if self.log.len() == RING {
            self.log.pop_front();
        }
        self.log.push_back(LogEntry {
            timestamp: now(),
            record: self.next,
            version: 1,
            vendor: vendor.into(),
            event,
            sub_event,
            repetitions: None,
            arguments,
        });
        self.next += 1;
    }

    pub fn clock_valid(&self) -> bool {
        self.clock_valid
    }

    pub fn set_clock(&mut self, valid: bool) {
        if self.clock_valid == valid {
            return;
        }
        self.clock_valid = valid;
        if valid {
            self.last_sync = now();
        }
        self.record(if valid {
            Event::ClockRestored
        } else {
            Event::ClockInvalid
        });
    }

    /// Answer a `GET`, or `None` for a path this gateway does not offer.
    pub fn answer(&self, target: &str) -> Option<Vec<u8>> {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let d = self.device.as_str();
        if Ok(path) == smgw_wan::device_info::path(d).as_deref() {
            let info = DeviceInfo {
                manufacturer: "TST".into(),
                firmware: concat!("sim-", env!("CARGO_PKG_VERSION")).into(),
            };
            return Some(encode::device_info(&info, d));
        }
        let object = Object::ALL
            .into_iter()
            .find(|o| o.path(d).is_ok_and(|p| p == path))?;
        Some(match object {
            Object::TimeSync => encode::time_sync(
                &TimeSync {
                    valid: self.clock_valid,
                    current_time: now(),
                    last_sync: Some(self.last_sync.clone()),
                    deviation_ok: Some(self.clock_valid),
                    deviation: None,
                    round_trip: None,
                },
                d,
            ),
            Object::SecurityModule => encode::security_module(
                &SecurityModule {
                    root_certificates: vec![1],
                    gwa_keys: vec![2],
                    external_auth: Some(true),
                },
                d,
            ),
            Object::FirmwareUpdate => encode::firmware_update(
                &FirmwareUpdate {
                    status: "idle".into(),
                    uri: None,
                },
                d,
            ),
            Object::Meters => {
                // "TST" packed as EN 13757-3 writes it.
                let address = WmbusAddress {
                    manufacturer: (20 << 10) | (19 << 5) | 20,
                    identification: 10_000_000 + self.serial % 10_000_000,
                    version: 1,
                    device_type: 2,
                };
                encode::meters(
                    &Meters {
                        visible: vec![IdentifiedMeter {
                            captured: now(),
                            peer: address,
                            meter: address,
                            status: 0,
                            accessibility: 0,
                            rssi: -62,
                            com_status: 0,
                        }],
                        install_mode: Some(false),
                    },
                    d,
                )
            }
            Object::SystemLog | Object::CalibrationLog => {
                let parameter = |name: &str| {
                    query
                        .split('&')
                        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
                };
                let from = parameter("q.fromidx").map_or(Some(0), |v| v.parse().ok())?;
                let count =
                    parameter("q.count").map_or(Some(MAX_LOG_ENTRIES), |v| v.parse().ok())?;
                let entries = if object == Object::SystemLog {
                    let rows = self.log.iter().filter(|e| e.record >= from);
                    rows.take(count).cloned().collect()
                } else {
                    Vec::new()
                };
                let page = Log {
                    entries,
                    signed: false,
                };
                encode::log(&page, object, d).ok()?
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smgw_wan::{
        FIXTURE_RECIPIENT,
        control::{Direction, Verdict, evidence},
        state::*,
    };

    #[test]
    fn the_log_is_a_ring_and_a_repeat_read_gets_only_what_is_new() {
        let mut state = State::new(&FIXTURE_RECIPIENT);
        let device = smgw_wan::logical_device(&FIXTURE_RECIPIENT);
        for _ in 0..RING {
            state.record(Event::OrderRefused);
        }
        let read = |state: &State, from| {
            let query = LogQuery {
                from_index: Some(from),
                count: None,
            };
            let path = query.path(Object::SystemLog, &device).unwrap();
            let body = state.answer(&path).unwrap();
            decode_log(&body, Object::SystemLog, &device)
                .unwrap()
                .entries
        };
        let all = read(&state, 1);
        assert_eq!((all.len(), all[0].record), (RING, 2));
        let last = all.last().unwrap().record;
        state.set_clock(false);
        let new = read(&state, last + 1);
        assert_eq!(new.len(), 1);
        assert_eq!(new[0].event, Event::ClockInvalid as u32);
    }

    #[test]
    fn the_log_proves_what_the_device_answered() {
        let device = smgw_wan::logical_device(&FIXTURE_RECIPIENT);
        let limit = Limit::new(Direction::Production, Some(3000), Some(60)).unwrap();
        let mut state = State::new(&FIXTURE_RECIPIENT);
        let mut from = 2;
        for (answer, verdict) in [
            (Device::Confirms, Some(true)),
            (Device::Refuses, Some(false)),
            (Device::Silent, None),
        ] {
            state.device_answer = answer;
            state.limit(limit);
            let query = LogQuery {
                from_index: Some(from),
                count: None,
            };
            let path = query.path(Object::SystemLog, &device).unwrap();
            let log =
                decode_log(&state.answer(&path).unwrap(), Object::SystemLog, &device).unwrap();
            from = log.entries.last().unwrap().record + 1;
            let found = evidence(&limit, &log.entries);
            assert!(found.sent.is_some());
            let confirmed = found.verdict.map(|v| matches!(v, Verdict::Confirmed(_)));
            assert_eq!(confirmed, verdict);
        }
        assert_eq!(state.active_limit().unwrap()["watts"], 3000);
    }

    #[test]
    fn the_consumer_log_is_not_offered() {
        let state = State::new(&FIXTURE_RECIPIENT);
        assert!(
            state
                .answer("/smgw/cosem/ldevs/etst0000000001.sm/objects/0000636203ff")
                .is_none()
        );
    }
}
