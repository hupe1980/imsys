# smgw-wan

`smgw-wan` is the wide-area (WAN) side of a German smart meter gateway (SMGW), for gateway administrators, gateway implementations and EMTs: what the administrator orders, how the gateway answers, and how the EMT opens what the gateway delivers. `gwad`, the imsys reference administrator, is built on it. The administrator orders and never holds a meter value (TR-03109-1 v2.0 §2.2.3, PP-0073 FDP_ACF.1.4); the values travel from the gateway to the EMT, signed and encrypted.

| Module | Feature | Gives you |
| --- | --- | --- |
| `trigger` | | BSI WAN-API 2.0.0 delivery orders: a historic export (`requestHistoricMeterReadings`) or an on-demand delivery (`objects/01005e31803b`), the gateway's answer, and its `cor:error` refusal as `VENDOR.EVENT.SUB` |
| `control` | | Power limits: a cap for a time or its lift, and the evidence in the system log (BSI.12020, BSI.12021) that the device confirmed or refused it. WAN-API 2.0.0 has no such operation, so the order is a lab profile |
| `export` | | The delivered content: gateway, meter channel, three-slot window and exact `coefficient × 10^scale` records, in a lab representation of the content TR-03109-1 v2.0 Annex 2 defines |
| `device_info` | | Verify the device information a gateway reports against its commissioning |
| `state` | | The gateway's own state: time sync, security module (key references only), firmware update, the wM-Bus meters it sees, and its system and calibration logs. Request paths and bounded decoders bound to the commissioned logical device. The consumer log has no path |
| `encode` | | The same state objects, logs and device information written as WAN-API documents, for a gateway or a simulator |
| `management` | `transport` | Read a gateway's whole state, or a log from a record number on, over its callback |
| `transport` | `transport` | Credential bundles, pinned mutual TLS, the callback handshake and HTTP framing for orders and INFO-REPORT |
| `gwa` | `transport` | The administrator's side: sign a wake-up, take the gateway's pinned callback on a shared listener and run an order or any exchange on it, within 12 seconds |
| `emt` | `cms` | INFO-REPORT content: the gateway seals an export as CMS SignedData inside EnvelopedData, and the EMT opens it only from a commissioned gateway, directly or through a trusted relay |

```rust
use smgw_wan::{ProfileWindow, trigger::{Refusal, Trigger, lab_profile}};

// Order the three quarter-hours from 00:15 UTC.
let order = Trigger::historic(lab_profile(), ProfileWindow::new(900)?);
assert_eq!(order.method(), "POST");

// The gateway could not read its meter.
let refusal: Refusal = "TST.1.0".parse()?;
assert!(refusal.is_meter_unavailable());
# Ok::<(), Box<dyn std::error::Error>>(())
```

An opened delivery carries a digest of its signed content. Every sealing uses a fresh content key, so a repeated delivery of the same values differs on the wire but not in its digest: key deduplication on it.

The `transport` and `cms` features use OpenSSL (through `smgw-sec` for TLS), which supplies the Brainpool curves BSI TR-03116-3 requires.

MSRV 1.90. [Build your own administrator](https://hupe1980.github.io/imsys/guide/service-kit/) · [Run the administrator, gateway, meter and EMT](https://hupe1980.github.io/imsys/guide/services/) · [Device information](https://hupe1980.github.io/imsys/guide/device-info/)

Licensed under MIT OR Apache-2.0.
