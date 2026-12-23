# gwa-events

`gwa-events` is the catalogue of CloudEvents a smart meter gateway administrator (`gwad`, the imsys reference GWA) sends, for the platforms that consume them: each type's wire name, its versioned closed JSON Schema, its data classification and, with features, its typed `data` and a strict envelope. Route on `dataschema`, never on `type`.

| Type | Sent when | `data` |
| --- | --- | --- |
| `de.imsys.gateway.delivery.accepted` | A gateway accepted an order and delivers to its EMT | `DeliveryAccepted` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.delivery.accepted.json) |
| `de.imsys.gateway.delivery.failed` | A gateway refused an order | `DeliveryFailed` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.delivery.failed.json) |
| `de.imsys.gateway.delivery.superseded` | An operator replaced a pending order with a successor | `DeliverySuperseded` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.delivery.superseded.json) |
| `de.imsys.gateway.limit.confirmed` | The device confirmed a power limit or its lift | `LimitConfirmed` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.limit.confirmed.json) |
| `de.imsys.gateway.limit.failed` | A limit was refused, not answered or not delivered | `LimitFailed` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.limit.failed.json) |
| `de.imsys.gateway.limit.ended` | A confirmed cap expired, was replaced or was lifted | `LimitEnded` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.limit.ended.json) |
| `de.imsys.gateway.control-path.tested` | A test of the site's control path ended | `ControlPathTested` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.control-path.tested.json) |
| `de.imsys.gateway.state.changed` | A gateway reported its state, or the inventory changed it; `data` is the whole state | `StateChanged` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.state.changed.json) |
| `de.imsys.gateway.alarm.raised` | A gateway's clock is invalid, or its log holds a watched event | `AlarmRaised` · [schema](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.alarm.raised.json) |

Every type is about a household's meter: `dataclassification: confidential`, `dataregulation: GDPR`, `datacategory: standard`. An emitter may raise the classification of one event, never lower it. No type carries a meter value: the gateway delivers those to its EMT, and the administrator never holds them (TR-03109-1 v2.0 §2.2.3).

| Feature | Adds | Needs |
| --- | --- | --- |
| *(none)* | `EventType`, `find`, `all`, classification and GDPR category | nothing: `no_std`, no allocator, no I/O |
| `serde` | `payload`: typed `data` for each type | `alloc` |
| `envelope` | `envelope::build` and `envelope::open_as` on [cloudevents-kit](https://crates.io/crates/cloudevents-kit), with time, partition key, actor and classification as required arguments | `serde_json` |
| `schema` | `EventType::schema()`: the published JSON Schema, embedded | nothing |

Open what you received as exactly the type you expect. Anything else is refused: another type or `dataschema`, a lowered or unknown classification, or a missing GDPR marker, partition key or time.

```rust
use gwa_events::{DELIVERY_FAILED, envelope, payload::{DeliveryFailed, FailureReason}};

let event = envelope::open_as(DELIVERY_FAILED, &body)?;
let failed: DeliveryFailed = event.data_as()?;
if failed.reason == FailureReason::MeterUnavailable {
    println!("order {} on {}: meter unavailable ({})", failed.order.order, failed.order.gateway, failed.refusal);
}
```

`cargo run -p gwa-events --features envelope --example envelope` builds an event the way the desk does and opens it the way a receiver does.

MSRV 1.85. [Events guide](https://hupe1980.github.io/imsys/guide/events/) · [API docs](https://docs.rs/gwa-events)

Licensed under MIT OR Apache-2.0.
