# Changelog

## 0.7.0

- **Breaking:** `smgw-lmn` requires mbus-kit 0.4, which it re-exports as `smgw_lmn::mbus::protocol`. The OMS import behaves as before.
- `gwad` names the erased installation's gateway in `erasure@1`'s `also_known_as` as `{kind: device, id: <recipient>}`, beside its units.
- The stack's commands: `just doctor`, `demo`, `demo-down`, `dev`, `db-up`, `db-down`, `examples` and `ci`. The authenticated MMS read is now `just mms`; `just check` is gone (use `just ci`).
- Moved `desk/` to `web/desk/`, the published OpenAPI and event schemas from `site/static/contracts/` to `schemas/` (their URLs are unchanged), and `scripts/` into `xtask/`.

## 0.6.0

The workspace becomes imsys, a smart meter gateway administrator: six new crates, the `gwad` desk and two simulators.

### New crates

- `smgw-core`: the nine allocation-free TAF engines (1, 2, 6, 7, 8, 9, 10, 14, 15) and the wake-up parser. **Breaking:** they moved out of `smgw`, which re-exports them and gates its adapters behind `cls` and `lmn`.
- `smgw-sec`: Brainpool signatures and software or PKCS#11-backed TLS identities. **Breaking:** `WakeUpVerifier` takes a commissioned verifier.
- `smgw-lmn`: all-or-nothing TAF 15 imports from DLMS/COSEM (dlms-cosem-kit 0.4), SML profile packs and push readouts (sml-kit 0.1.2) and authenticated OMS gas telegrams (mbus-kit 0.3). Mode 5 and ELL-only telegrams are refused as unauthenticated. `smgw` exposes them as `lmn`, `lmn-sml` and `lmn-oms`.
- `mme`: a fixed-capacity electricity meter model with consumption periods.
- `gwa-core`: the administrator's signed wake-up, authenticated callback, profile-window read and device-information verification.
- `gwa-events`: the CloudEvents catalogue of the GWA desk: type names, closed schema URIs and GDPR classification.

### smgw-cls

- CLS.EEDI power controls over MQTT 5 (`eedi`, cls-eedi 0.3), including production limits through the EEBUS Energy Guard.
- ring is the only rustls provider; `cargo deny` bans `aws-lc-rs`, so cross builds need no CMake.

### Administrator and tools (not published)

- `gwad`: PostgreSQL gateway inventory with reviewed commissioning, viewer and dispatcher grants or organization sign-in, durable dispatch receipts, signed read-outcome events with `erasure@1`, and a REST API under `/api/v1` with an OpenAPI 3.1 document, idempotent submission, RFC 9457 problem details and OPS-1 probes and metrics.
- The GWA desk in `desk/`: React and TypeScript, typed by the OpenAPI document, keyboard-first, light and dark, and laid out for phones. `gwad ui ADDR --desk desk/dist` serves it.
- `tools/mme-sim` and `tools/smgw-sim` simulate the meter (DLMS/COSEM or SML) and the gateway; `scripts/run-consoles.py` starts a commissioned lab.
- The published crates need Rust 1.90 (`gwa-events` 1.85), `gwad` needs 1.94, and the desk build needs Node 26.

## 0.5.0

- **Breaking change.** Gateway wake-ups moved from `smgw_cls::wakeup` to `smgw::wakeup`. Enable `wakeup`, `wakeup-verify` or `wakeup-store` on the `smgw` dependency.
- `smgw` now includes allocation-free simulators for the seven BSI v1.1 metering use cases and v2.0 TAF 8 and TAF 15. Each profile has a runnable example.
- The two crates now share a workspace version. `smgw::cls` re-exports the CLS library.
- `smgw-cls` can import fixed-start FSCH tariff schedules over blocking or async MMS with `fsch-tariff`. The `mms_tariff` example reads a full day through the loopback gateway.

## 0.4.0

- Added FNN relay simulation with independent generation and load controls, commissioned MMS contact feedback, and an allocation-free Module 3 tariff lookup.

## 0.3.0

- Extended the FNN bridge with production limits (LPP) and signed active-power readback from a grid connection point (MGCP) or individual device (MPC).

## 0.2.0

- Added an allocation-free CLS session engine with deadlines, cancellation and bounded retries.
- Added a mutually authenticated loopback gateway, a test PKI generator and an IEC 61850 MMS meter-read example.
- Added an adapter for mapping authorized IEC controls to EEBUS consumption limits.
- Added offline wake-up parsing and signature verification, with optional redb storage for replay protection across restarts and signer rotation.

## 0.1.0

- Published `smgw-cls` with the reconnect-delay helper.
- Published the `smgw` placeholder crate.
