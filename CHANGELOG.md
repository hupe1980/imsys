# Changelog

## 0.11.0

The desk limits a device behind a gateway and proves from the gateway's log that the device confirmed it.

### Crates

- `smgw-wan`: `control` holds power limits and reads their evidence (BSI.12020, BSI.12021) from the system log. `Trigger::Limit` orders one, as a lab profile. **Breaking:** `Trigger::device` is gone.
- `gwa-events`: `de.imsys.gateway.limit.confirmed`, `.failed`, `.ended` and `de.imsys.gateway.control-path.tested`. **Breaking:** `StateChanged` carries `tr_certificate`. The envelope builds on cloudevents-kit 0.3.
- **Breaking:** `smgw-cls` builds on eebus 0.19, cls-eedi 0.4 and metering 0.40, `smgw-lmn` on mbus-kit 0.5.

### Administrator (`gwad`, not published)

- Orders of kind `limit` cap or lift consumption or production. They complete on the device's confirmation, and fail with the reason when it refuses or stays silent. CLI: `gwad submit KEY RECIPIENT --limit`.
- A platform account's limit is dispatched at once, in a slot kept for limits.
- `gwad installation set` records the site's control path (`box` or `direct`), relay contacts and a declared zero feed-in.
- `gwad quota` compares a portfolio with the rollout quotas of § 45(1) MsbG as in force from 2027.
- A gateway certified to TR-03109-1 v1.1 can no longer be newly commissioned after 2027-12-31. A manifest may name the gateway's `tr_certificate`.
- The desk's rail counts what waits: orders to dispatch, stopped or failed, limits in force, and gateways that need attention. One decision dispatches a selection of orders. Orders are found by metering point or reference, and the order form searches the whole fleet. API: `GET /api/v1/queues` and new order filters; MCP: `get_queues`.
- Every list and count answers in about 0.2 seconds with 200,000 gateways and 2 million orders, measured on one laptop.
- The desk speaks German and English, shows German time, and has a command palette and keyboard shortcuts. A list stays beside the open order or gateway on a wide screen. Dispatch shows what goes out and asks once.
- The order form places limits. An order's page shows when the device confirmed, with the log entry, and when the limit ended.
- `erasure@1` also deletes the household's limits and their events, including one written while the erasure runs.
- **Breaking:** the schema changed. Initialize a fresh database with `gwad init`.

### Simulators

- `smgw-sim` passes limits to a simulated device that confirms, refuses or stays silent. `just demo` opens with a limit in force.

## 0.10.0

The desk records each gateway's TR-03109-1 edition and certificate end date, and orders only from gateways that have the WAN-API.

### Crates

- **Breaking:** `gwa-events`: `StateChanged` carries `tr_edition` and `certificate_expires`, and the schema of `de.imsys.gateway.state.changed` requires both. The other crates change only their version.

### Administrator (`gwad`, not published)

- **Breaking:** a manifest `upsert` names the gateway's TR-03109-1 edition, `"tr_edition": "1.1"` or `"2.0"`. The desk reads the end date from the pinned certificate. Both are part of the reviewed revision, the API and `de.imsys.gateway.state.changed`. Initialize a fresh database with `gwad init`.
- A gateway on edition 1.1 has no WAN-API: placing or superseding an order for it is refused with the reason.
- The directory finds certificates that expire within 90 days (`certificate_before` in the API), and `imsys_gateways_certificate_expiring` counts them.
- The directory's filter for silent gateways leaves out retired ones, as the metric does.
- A link that filters by order kind, completed orders, gateway health or firmware opens its view after organization sign-in.

## 0.9.0

The desk reads what a gateway reports about itself, raises alarms and publishes both as events.

### Crates

- `smgw-wan`: `management` reads a gateway's whole state, or a log from a record number on, over the pinned callback. `encode` writes the state objects, logs and device information for gateways and simulators. `identification` and `logical_device` derive a gateway's printed number and WAN-API device from its recipient.
- `gwa-events`: `de.imsys.gateway.state.changed` (the gateway's whole state) and `de.imsys.gateway.alarm.raised`, with typed payloads and schemas. The envelope builds on cloudevents-kit 0.2.
- `smgw-cls`: metering 0.36.

### Administrator (`gwad`, not published)

- Orders of kind `state`, `system_log` and `calibration_log` read the gateway and end `completed`. The desk's gateway page shows state, alarms and logs; the directory filters by open alarm, invalid clock, silence and firmware. CLI: `gwad submit KEY RECIPIENT --state|--system-log|--calibration-log`.
- Alarms: an invalid clock, or a log event named in `GWAD_ALARM_EVENTS`, opens one; a dispatcher acknowledges it with a note.
- `GET /api/v1/events` is a pull feed of the desk's events within the caller's grant, with a cursor and `410` once that event is gone.
- MCP tools `get_gateway_state` and `list_gateway_log`. Metrics `imsys_gateways`, `imsys_gateways_clock_unsynchronized`, `imsys_gateways_silent` and `imsys_alarms_open`.
- `erasure@1` also clears the household's visible meters, log arguments, alarm notes and state and alarm events.
- **Breaking:** event ids are UUIDv7 and need PostgreSQL 18. `deploy/after-restore.sql` is gone: a restored database never reuses an id. `window_start` is absent on state and log orders. Initialize a fresh database with `gwad init`.

### Simulators

- `smgw-sim` answers state and log reads and can lose and restore its clock synchronization. `just demo` opens with one gateway in alarm.

## 0.8.0

The administrator orders, the gateway delivers: `gwad` never holds a meter value (TR-03109-1 v2.0 §2.2.3, PP-0073 FDP_ACF.1.4).

### Crates

- **Breaking:** `smgw-wan` (new) replaces `gwa-core` and the `smgw` `management` feature. `trigger`: WAN-API 2.0.0 delivery orders, historic (`requestHistoricMeterReadings`) or on demand (`objects/01005e31803b`), and the gateway's `cor:error` refusal. `state`: bounded decoders for time sync, security module, firmware update, visible wM-Bus meters and the system and calibration logs, each bound to the commissioned logical device; the consumer log has no path. `gwa`: sign a wake-up, take the pinned callback on a shared listener, run an order or any exchange. `emt` (`cms`): INFO-REPORT sealing and opening, with a digest that recognizes a repeated delivery.
- `gwa-service` (new, D-023): the HTTP shell of an administrator's desk, with `mcp` (read operations as MCP tools generated from the OpenAPI `x-mcp` declarations) and `oauth` (RFC 9068 access tokens, RFC 9728 metadata, RFC 6750 challenges).
- `gwa-events`: typed `data` (`serde`), a strict envelope that refuses a lowered classification (`envelope`) and the embedded schemas (`schema`). The default build stays dependency-free and `no_std`.
- `smgw-cls`: iec61850-kit 0.9; the `zaehlzeit` feature expands a Module 3 Zählzeitdefinition into a `TariffSchedule` with metering 0.34's Berlin calendar, holidays and daylight-saving rules.
- **Breaking:** aws-lc-rs is the only rustls provider; `cargo deny` bans ring. The bare-metal crates link no TLS provider.

### Administrator (`gwad`, not published)

- **Breaking:** `/api/v1/orders` with a required `kind` (`historic`, `on_demand`) replaces reads; the desk records only the gateway's answer. Events: `de.imsys.gateway.delivery.accepted`, `.failed`, `.superseded`, none with a value. MCP tools: `list_orders`, `get_order`.
- Platform accounts (D-019): `gwad account create|list|revoke` binds an OAuth client to `viewer` or `submitter` and a scope. `gwad ui --mcp` serves the read operations at `/mcp` to viewers.
- **Breaking:** metrics are prefixed `imsys_`; the inbox deduplicates per sender (`409`); every event names its cause in `authtype` and `authid` (CE-10).
- Backup and restore are documented and drilled in CI. Run `deploy/after-restore.sql` once on a restored database.

### Simulators

- `emt-sim` opens each delivery only from its commissioned gateway and keeps a repeated delivery once. `smgw-sim` answers orders and delivers to it.

### Release

- Each release publishes `ghcr.io/hupe1980/imsys-gwad` (distroless, non-root) with build provenance and two attested SBOMs: CycloneDX 1.6 for `gwad`'s dependencies (BSI TR-03183-2) and SPDX 2.3 for the image. Every workflow action is pinned to a commit SHA.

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
