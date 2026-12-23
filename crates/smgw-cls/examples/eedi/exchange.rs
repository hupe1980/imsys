//! Drive both synchronous MQTT roles on the example's blocking worker.
use smgw_cls::eedi::{
    engine::{Backend, BackendEvent, Clock, ControlPath, DeviceEvent, LocalDevice, Outcome},
    transport::{
        Role, Routes, Target,
        mqtt::{Broker, Session, SessionEvent},
    },
    wire::{Control, Limit, Message, Payload, Power, State},
};
use std::{
    error::Error,
    io,
    net::Ipv4Addr,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
const TARGET: &str = "local";
const CONTROL_ID: &str = "limit-1";
const READ_ID: &str = "read-1";
const STATE_ID: &str = "state-1";
const START: Clock = Clock::new(1_800_000_000, 0);
const LATER: Clock = Clock::new(1_800_000_010, 10);

fn consumption(seconds: u32) -> Power<Limit> {
    Power {
        consumption: Some(Limit {
            value: 4200,
            active: true,
            duration: Some(seconds),
        }),
        production: None,
    }
}

fn commissioned_control() -> Control {
    Control {
        limits: Some(consumption(60)),
        ..Control::default()
    }
}

/// This simulated load admits one specific control and counts physical dispatches.
struct Equipment {
    device: LocalDevice,
    dispatches: usize,
}

impl Equipment {
    fn new() -> Result<Self> {
        let mut device = LocalDevice::new(ControlPath::ControlBox, TARGET, "device", false, 8);
        device.capabilities("capabilities-1", vec!["lpc".into()], START)?;
        Ok(Self {
            device,
            dispatches: 0,
        })
    }

    fn reply(&mut self, message: &Message, now: Clock) -> Result<Message> {
        let commissioned = match &message.payload {
            Payload::Control(command) => {
                message.id == CONTROL_ID && command == &commissioned_control()
            }
            Payload::Read(read) => message.id == READ_ID && read.parameters == ["limits"],
            _ => false,
        };
        if !commissioned || message.relation.is_some() {
            return Err("device received an uncommissioned request".into());
        }
        match self.device.receive(TARGET, message, STATE_ID, now)? {
            DeviceEvent::Reply(reply) => Ok(*reply),
            DeviceEvent::Apply { request_id } => {
                let dispatch = self.device.control_for_dispatch(&request_id, now)?;
                if dispatch.as_ref() != Some(&commissioned_control()) {
                    return Err("equipment refused the dispatch".into());
                }
                self.dispatches += 1;
                self.device
                    .complete(&request_id, Outcome::Accepted, now)?
                    .ok_or_else(|| "missing equipment acknowledgement".into())
            }
            DeviceEvent::Silent => Err("device did not return an equipment outcome".into()),
        }
    }
}

fn session(role: Role, principal: &str, port: u16, password: String) -> Result<Session> {
    let broker = Broker::loopback(principal, Ipv4Addr::LOCALHOST.into(), port)?
        .credentials(principal.into(), password)?;
    let routes = Routes::new("smgw/down", "smgw/up")?;
    Ok(Session::new(broker, role, routes, principal)?)
}

fn budget(deadline: Instant, phase: &str) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::TimedOut, format!("timed out during {phase}")).into()
        })
}

fn ready(session: &mut Session, deadline: Instant) -> Result<()> {
    loop {
        match session.poll(budget(deadline, "MQTT subscription")?)? {
            None => {}
            Some(SessionEvent::Ready) => return Ok(()),
            Some(_) => {
                return Err("unexpected MQTT event before subscription acknowledgement".into());
            }
        }
    }
}

/// Advance both MQTT clients. A queued publication only reaches the broker when
/// the sender is polled, including while the receiver waits for the response.
fn delivery(sender: &mut Session, receiver: &mut Session, deadline: Instant) -> Result<Message> {
    loop {
        for (link, receiving) in [(&mut *sender, false), (&mut *receiver, true)] {
            let wait = budget(deadline, "MQTT delivery")?.min(Duration::from_millis(5));
            match link.poll(wait)? {
                None
                | Some(SessionEvent::Message {
                    target: Target::Presence,
                    ..
                }) => {}
                Some(SessionEvent::Message {
                    target: Target::Local,
                    message,
                }) if receiving => {
                    return Ok(*message);
                }
                Some(SessionEvent::NoSubscribers { .. }) => {
                    return Err("MQTT publication had no subscriber".into());
                }
                Some(_) => return Err("unexpected MQTT publication or session event".into()),
            }
        }
    }
}

fn verify_ack(backend: &mut Backend, ack: &Message) -> Result<()> {
    if ack.id != CONTROL_ID || ack.relation.as_deref() != Some(CONTROL_ID) {
        return Err("acknowledgement did not identify the issued control".into());
    }
    match backend.receive(TARGET, ack, "unused", START)? {
        BackendEvent::Acknowledged {
            request_id,
            error_number: 0,
        } if request_id == CONTROL_ID => Ok(()),
        _ => Err("device did not acknowledge successful equipment acceptance".into()),
    }
}

fn verify_state(backend: &mut Backend, reply: &Message) -> Result<(i64, u32)> {
    let expected = State {
        timestamp: LATER.unix_seconds,
        limits: Some(consumption(50)),
        ..State::default()
    };
    if reply.id != STATE_ID
        || reply.relation.as_deref() != Some(READ_ID)
        || !matches!(&reply.payload, Payload::State(state) if state == &expected)
        || !matches!(
            backend.receive(TARGET, reply, "unused", LATER)?,
            BackendEvent::StateUpdated
        )
        || backend.state() != Some(&expected)
    {
        return Err("selective readback did not confirm 4200 W with 50 s remaining".into());
    }
    let observed = backend
        .state()
        .and_then(|s| s.limits.as_ref())
        .and_then(|p| p.consumption.as_ref())
        .ok_or("missing consumption readback")?;
    Ok((
        observed.value,
        observed.duration.ok_or("missing limit duration")?,
    ))
}

pub(super) struct Receipt {
    pub(super) dispatches: usize,
    pub(super) watts: i64,
    pub(super) remaining_seconds: u32,
}

pub(super) fn run(
    device_port: u16,
    broker_port: u16,
    device_password: String,
    backend_password: String,
) -> Result<Receipt> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut backend_link = session(Role::Backend, "backend", broker_port, backend_password)?;
    let mut device_link = session(Role::LocalDevice, "device", device_port, device_password)?;
    ready(&mut backend_link, deadline)?;
    ready(&mut device_link, deadline)?;

    let mut backend = Backend::new(TARGET, "backend", 8);
    let mut equipment = Equipment::new()?;
    let mut exchange = |request: &Message, clock: Clock| -> Result<Message> {
        backend_link.publish(&Target::Local, request)?;
        let incoming = delivery(&mut backend_link, &mut device_link, deadline)?;
        let reply = equipment.reply(&incoming, clock)?;
        device_link.publish(&Target::Local, &reply)?;
        delivery(&mut device_link, &mut backend_link, deadline)
    };

    let control = backend.send_control(CONTROL_ID, commissioned_control(), START)?;
    let ack = exchange(&control, START)?;
    verify_ack(&mut backend, &ack)?;
    if exchange(&control, LATER)? != ack {
        return Err("redelivery did not return the original acknowledgement".into());
    }
    let read = backend.read(READ_ID, vec!["limits".into()])?;
    let (watts, remaining_seconds) = verify_state(&mut backend, &exchange(&read, LATER)?)?;
    if equipment.dispatches != 1 {
        return Err("expected exactly one equipment dispatch".into());
    }

    device_link.disconnect(budget(deadline, "device disconnect")?)?;
    backend_link.disconnect(budget(deadline, "backend disconnect")?)?;
    Ok(Receipt {
        dispatches: equipment.dispatches,
        watts,
        remaining_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_control_reuses_completion_without_extending_limit() -> Result<()> {
        let mut backend = Backend::new(TARGET, "backend", 8);
        let mut equipment = Equipment::new()?;
        let command = backend.send_control(CONTROL_ID, commissioned_control(), START)?;
        let first = equipment.reply(&command, START)?;
        verify_ack(&mut backend, &first)?;
        assert_eq!(equipment.reply(&command, LATER)?, first);
        let read = backend.read(READ_ID, vec!["limits".into()])?;
        verify_state(&mut backend, &equipment.reply(&read, LATER)?)?;
        assert_eq!(equipment.dispatches, 1);
        Ok(())
    }

    #[test]
    fn rejects_other_controls_without_dispatch() -> Result<()> {
        let mut equipment = Equipment::new()?;
        let valid = commissioned_control();
        let different = Control {
            limits: Some(consumption(59)),
            ..Control::default()
        };
        for (id, payload) in [("other", valid), (CONTROL_ID, different)] {
            let message = Message::new(id, "backend", Payload::Control(payload));
            assert!(equipment.reply(&message, START).is_err());
        }
        assert_eq!(equipment.dispatches, 0);
        Ok(())
    }

    #[test]
    fn mismatched_reply_ids_and_relations_cannot_confirm_success() -> Result<()> {
        let mut backend = Backend::new(TARGET, "backend", 8);
        let mut equipment = Equipment::new()?;
        let command = backend.send_control(CONTROL_ID, commissioned_control(), START)?;
        let ack = equipment.reply(&command, START)?;
        let mut wrong_id = ack.clone();
        wrong_id.id = STATE_ID.into();
        assert!(verify_ack(&mut backend, &wrong_id).is_err());
        assert!(verify_ack(&mut backend, &ack.clone().related_to(READ_ID)).is_err());
        verify_ack(&mut backend, &ack)?;
        let read = backend.read(READ_ID, vec!["limits".into()])?;
        let state = equipment.reply(&read, LATER)?;
        assert!(verify_state(&mut backend, &state.clone().related_to(CONTROL_ID)).is_err());
        let mut wrong_state = state.clone();
        wrong_state.id = CONTROL_ID.into();
        assert!(verify_state(&mut backend, &wrong_state).is_err());
        verify_state(&mut backend, &state)?;
        Ok(())
    }

    #[test]
    fn silent_broker_subscription_respects_worker_deadline() -> Result<()> {
        // The kernel accepts the TCP connection. No broker sends a CONNACK.
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let mut link = session(
            Role::Backend,
            "backend",
            listener.local_addr()?.port(),
            String::new(),
        )?;
        let deadline = Instant::now() + Duration::from_millis(50);
        let error =
            ready(&mut link, deadline).expect_err("a silent broker cannot confirm a subscription");
        assert_eq!(
            error.downcast_ref::<io::Error>().map(io::Error::kind),
            Some(io::ErrorKind::TimedOut)
        );
        Ok(())
    }
}
