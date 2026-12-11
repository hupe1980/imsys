//! Build a `de.imsys.gateway.delivery.accepted` event as the desk does, then
//! open it as a receiver would and route on its order.
//!
//! `cargo run -p gwa-events --features envelope --example envelope`
use gwa_events::{
    DELIVERY_ACCEPTED,
    envelope::{self, Actor, Envelope, Refusal},
    payload::{DeliveryAccepted, Kind, Order, Window},
};

fn main() -> Result<(), Refusal> {
    let data = DeliveryAccepted {
        order: Order {
            order: 42,
            gateway: "0e5453540000000001".into(),
            kind: Kind::Historic,
            window: Window {
                start: "2026-11-30T09:00:00Z".into(),
                end: "2026-11-30T09:45:00Z".into(),
                period_seconds: 900,
            },
            client_reference: Some("order-7".into()),
            metering_point: Some("DE0001234567890123456789012345678".into()),
        },
    };
    let sent = envelope::build(
        DELIVERY_ACCEPTED,
        &Envelope {
            id: "0193a1b2-0001-7e4f-8a9b-0c1d2e3f4a5b",
            source: "https://gwa.example/tenants/lab/imsys",
            time: "2026-11-30T09:46:00Z",
            partitionkey: "DE0001234567890123456789012345678",
            actor: Actor::user("e-1042"),
            subject: Some("order-7"),
            cause: None,
            classification: None,
        },
        &data,
    )?;
    let bytes = envelope::to_vec(&sent);
    println!("{}", String::from_utf8_lossy(&bytes));

    // The receiver's side: refuse anything that is not exactly this type.
    let received = envelope::open_as(DELIVERY_ACCEPTED, &bytes)?;
    let accepted: DeliveryAccepted = received.data_as()?;
    println!(
        "order {} accepted by gateway {}; the readings go to its EMT",
        accepted.order.order, accepted.order.gateway
    );
    Ok(())
}
