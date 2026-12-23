# gwad

`gwad` is the imsys reference smart meter gateway administrator (GWA): it orders commissioned gateways to deliver their meter values to their EMT, records each gateway's answer, limits devices with evidence, reads gateway state and logs, raises alarms, and serves the REST API, read-only MCP tools and the browser desk. PostgreSQL stores the gateway recipient, peer certificate fingerprint, the order's kind and window, dispatch timestamps, the answer, and the gateway's last state, logs and alarms. It never stores a meter value (TR-03109-1 v2.0 §2.2.3).

To try the desk, run `just demo` from the workspace root. `gwad` needs Rust 1.94 and is built on [gwa-service](../../crates/gwa-service/) and [smgw-wan](../../crates/smgw-wan/).

<a href="../../site/static/img/desk-gateway-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="../../site/static/img/desk-gateway-dark.webp"><img src="../../site/static/img/desk-gateway-light.webp" alt="A gateway's page: commissioned identity, state with an unsynchronized clock, an open alarm and the system log" width="1280"></picture></a>

## Install and commission

`gwad` needs PostgreSQL 18. Set `GWAD_DATABASE_URL` from your service environment and run `gwad init` once in a fresh database. The initialization role needs permission to create the `gwad` schema. Use a direct connection or a session-pooling endpoint. Remote TCP connections verify the server's certificate and hostname; supply `sslrootcert` in the URL for a private CA.

Set `GWAD_PROVISIONING` to the trusted local policy, then commission the gateways. The [commissioning walkthrough](../../site/content/guide/services.md#commission-the-gateway) includes a working policy and manifest.

```sh
gwad inventory preview gateways.json > review.json
gwad inventory apply review.json install-01 --reason "Commission lab meters"
gwad inventory receipt install-01
just desk
gwad ui 127.0.0.1:0 --desk web/desk/dist
```

- The preview shows the target revision, peer pin and pending-order count. Apply commits the reviewed batch as one transaction; a stale preview or busy gateway leaves it unapplied. Retry a lost response with the same request ID.
- `--desk` serves the built [desk](../../web/desk/), read once at start; without it `gwad` serves only the REST API.
- Add callback addresses to the policy and restart to bind those listeners. Routes can share a listener. Run one callback-owning desk per fleet database, and stop it before using a one-shot CLI worker on the same address. If an address is occupied at startup, the desk still shows receipts; restore the listener and restart to resume dispatch.

## Access

| Who | How | Can |
| --- | --- | --- |
| Employee, organization | Workforce mode: a confidential OpenID Connect client on a dedicated HTTPS origin; a local administrator binds each issuer and subject to an employee ID, role and recipients. [Workforce setup](../../site/content/guide/workforce.md) | by role |
| Employee, local | `gwad grant alex dispatcher 0e5453540000000001`, `gwad grant sam viewer --all`: prints a private credential valid for eight hours; repeating rotates it and replaces the assignments. `gwad revoke alex` | by role |
| Platform | `gwad account create NAME LABEL viewer\|submitter --issuer ISSUER --client CLIENT_ID RECIPIENT...\|--all`, issuers in `GWAD_ACCOUNTS_CONFIG`; `gwad account revoke NAME`. [Platform accounts](../../site/content/guide/api.md#platform-accounts) | view, or place orders |

A viewer inspects assigned gateways and their orders. A dispatcher also places, dispatches and supersedes orders and acknowledges alarms. A submitter places orders; only its power limits are dispatched without a person. Revocation takes effect on the next request. CLI operations are attributed to `local-cli`.

## Orders

**Dispatch order** records the employee's decision and returns immediately; reopen the order for its receipt, attempts and the gateway's answer. Order details show the submitter, the latest 20 dispatch attempts and any certificate replacement. A changed route or an older revision needs a reviewed successor. Filter by status or recipient, or enter `#123` to open order 123.

- Each receipt allows three reservations within ten minutes. After a transport failure the next waits at least five seconds, then thirty.
- A crash can leave delivery uncertain: a repeated order can reach the gateway twice, its EMT keeps the values once, and each order stores one answer.
- One desk runs four exchanges at once and keeps a fifth slot for limits, one per recipient; each holds one PostgreSQL session. The database admits up to 1,000 open receipts.

One-shot from the CLI:

```sh
gwad submit morning-order 0e5453540000000001 --window-start 900
gwad run 1
gwad get 1
```

A historic order covers three quarter-hour slots; `--on-demand` orders the current reading. `run` prints `accepted`, or `failed` with the refusal code. `--state`, `--system-log` and `--calibration-log` read the gateway itself and end `completed`. After a reviewed replacement, `gwad supersede ORDER_ID REVISION --reason TEXT`, then run the successor.

## Power limits and quotas

```sh
gwad installation set 0e5453540000000001 --metering-point DE0001234567890123456789012345678 --control-path box
gwad submit limit-1 0e5453540000000001 --limit consumption 4200 --duration 900
gwad run 2
gwad quota portfolio.json
```

A limit completes when the gateway's log shows the device's confirmation, and `gwad get` prints both log entries. `none` in place of the watts lifts the cap; `--test` tests the control path. `gwad quota` compares the locations you must equip with § 45 MsbG. [Power limits](../../site/content/guide/limits.md) · [Quota report](../../site/content/guide/quota.md)

## State, logs and alarms

A gateway's page shows its last contact, clock, firmware, security module, firmware update and visible meters, its alarms and its stored logs. **Refresh state** and **Fetch … log** place and dispatch the order in one step. A read is all or nothing, and a log read continues where the last one ended. The directory filters by open alarm, invalid clock, silence, expiring certificate and firmware version. A gateway commissioned as TR-03109-1 v1.1 has no WAN-API and takes no order.

`GWAD_ALARM_EVENTS=FNN.16004,…` names the log events that raise an alarm; an invalid clock always does. [Watch the fleet](../../site/content/guide/operations.md#watch-the-fleet)

## REST API and MCP

The API lives under `/api/v1` (orders at `/api/v1/orders`), described by the [OpenAPI 3.1 document](../../schemas/api/v1/openapi.json) served at `/api/v1/openapi.json`. Errors are RFC 9457 problem details. [REST API guide](../../site/content/guide/api.md)

- Place an order (`kind` `historic`, `on_demand`, `state`, `system_log`, `calibration_log` or `limit`) with `client_reference` in the body and in `Idempotency-Key`. A repeat returns the same order; a reused reference with other content gets `422`.
- Dispatch by posting `{"after":0}` to `/api/v1/orders/{id}/dispatches` on the first review and follow the `Location` of the `202`. Repeat the same body after a lost response; use a later receipt number only after a new review.
- `429` carries a five-second `Retry-After` at capacity, `503` a one-second one while the order is locked.

`gwad ui ADDR --mcp` serves the eight read operations as MCP tools at `/mcp`, to viewers only: a credential that can dispatch gets `403`, and no model runs in the desk. [Agents over MCP](../../site/content/guide/api.md#agents-over-mcp)

## Events and erasure

Bind each gateway to its household and add an `events` section with subscribers to the provisioning policy. Each delivery answer is then sent as a signed CloudEvent (`de.imsys.gateway.delivery.accepted`, `.failed`, `.superseded`) naming the metering point, each limit as `de.imsys.gateway.limit.confirmed`, `.failed` or `.ended`, and each state read and alarm as `de.imsys.gateway.state.changed` and `.alarm.raised`. `GET /api/v1/events` serves the same events to a platform without a webhook. A data-protection request erases the household from the CLI, or arrives as a signed `erasure@1` event on the inbound listener. [Events and erasure guide](../../site/content/guide/events.md)

```sh
gwad installation set 0e5453540000000001 --metering-point DE0001234567890123456789012345678 --unit hp-1
gwad events list
gwad erase metering-point DE0001234567890123456789012345678 --basis request
```

## Operations

`gwad ui ADDR --ops-listen ADDR` adds `/livez`, `/readyz` and OpenMetrics `/metrics` (prefixed `imsys_`) on a listener of their own. They carry counts, never a gateway, household or employee.

Each release publishes `ghcr.io/hupe1980/imsys-gwad`, a distroless non-root image with attested build provenance and SBOMs in CycloneDX 1.6 and SPDX. [Deploy, back up and restore](../../site/content/guide/operations.md)

The recovery tests take a dedicated database through `GWAD_TEST_DATABASE_URL` or start a disposable PostgreSQL container. [Service walkthrough](../../site/content/guide/services.md)
