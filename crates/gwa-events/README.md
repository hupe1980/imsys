# gwa-events

The CloudEvents types the imsys gateway administration desk (`gwad`) sends: each type's wire name, its versioned closed JSON Schema and its data classification. Build your consumer against it to name types without string typos, and route on `dataschema`, never on `type`.

| Type | Sent when | `dataschema` |
| --- | --- | --- |
| `de.imsys.gateway.read.completed` | A read's readings are committed | [`…/v1/de.imsys.gateway.read.completed.json`](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.read.completed.json) |
| `de.imsys.gateway.read.failed` | A read ended without readings | [`…/v1/de.imsys.gateway.read.failed.json`](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.read.failed.json) |
| `de.imsys.gateway.read.superseded` | A pending read was replaced by a successor | [`…/v1/de.imsys.gateway.read.superseded.json`](https://hupe1980.github.io/imsys/contracts/events/v1/de.imsys.gateway.read.superseded.json) |

Every type is about a household's meter: `dataclassification: confidential`, `dataregulation: GDPR`, `datacategory: standard`. An emitter may raise the classification of one event, never lower it.

```rust
use gwa_events::{Classification, EventType};

let kind: EventType = "de.imsys.gateway.read.completed".parse()?;
assert_eq!(kind.classification(), Classification::Confidential);
# Ok::<(), gwa_events::UnknownEventType>(())
```

No dependencies, `no_std`, no I/O, MSRV 1.85. [Events guide](https://hupe1980.github.io/imsys/guide/events/)

Licensed under MIT OR Apache-2.0.
