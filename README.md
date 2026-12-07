# imsys

> **Experimental.** These are pre-1.0 releases. APIs can change. Test with your counterparties before production use.

imsys is a Rust workspace for German smart meter gateway (SMGW) administration under BSI TR-03109: `gwad`, a reference gateway administrator (GWA) with a browser desk, the published crates other administrators build on, and simulators of the meter, the gateway and the EMT that run the whole exchange with fixture credentials.

The administrator orders, the gateway delivers. Under TR-03109-1 v2.0 §2.2.3 and PP-0073 FDP_ACF.1.4 the administrator never sees a reading: the gateway signs and encrypts the values and sends them straight to the external market participant (EMT). The desk records only the gateway's answer.

<a href="site/static/img/desk-order-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="site/static/img/desk-order-dark.webp"><img src="site/static/img/desk-order-light.webp" alt="The GWA desk showing order #1: a historic export the gateway accepted and delivered to its EMT, with its completed dispatch receipt" width="1280"></picture></a>

## Quick start

```sh
just doctor      # what is missing, with the fix
just demo        # the seeded desk, two simulated gateways and their meters; Ctrl-C stops it
```

Open the private links it prints. Advance the register in **mME**, pause reception or inspect events in **SMGW**, and dispatch the pending order in **GWA** as `demo-dispatcher`. The gateway reads its meter and delivers the values to the **EMT**, which shows them exactly. The two gateways read their meters over DLMS and SML and call one GWA listener. `just demo-down` removes what a killed demo left behind.

| GWA desk: orders and their outcome | EMT: the values the gateway delivered |
| --- | --- |
| <a href="site/static/img/desk-orders-light.webp" title="Open full size"><picture><source media="(prefers-color-scheme: dark)" srcset="site/static/img/desk-orders-dark.webp"><img src="site/static/img/desk-orders-light.webp" alt="The orders list with status tabs, a recipient lookup and two historic exports of the demo gateway" width="640"></picture></a> | <a href="site/static/img/emt-light.webp" title="Open full size"><picture><img src="site/static/img/emt-light.webp" alt="The EMT console: the latest delivery with three quarter-hour values in Wh, signed by the demo gateway" width="640"></picture></a> |

Select an image to open it at full size.

| Command | Does |
| --- | --- |
| `just dev` | The same estate from source, with the desk on hot reload, on the `just db-up` database |
| `just db-up` | A loopback PostgreSQL that `test` and `dev` use; `just db-down` removes it |
| `just fmt`, `just lint`, `just test` | Format; lint, contracts and the desk check; every test including the multi-process run |
| `just ci` | Lint, tests, examples and the site, as CI runs them |

For a standalone GWA, grant each employee viewer or dispatcher access to their recipients. [Operator setup](services/gwad/README.md) · [Organization sign-in](site/content/guide/workforce.md) · [Desk development](web/desk/README.md)

| Part | Role |
| --- | --- |
| [gwad](services/gwad/) | The reference administrator, built on the crates below: send a signed wake-up, order a delivery over the gateway’s pinned callback, record its answer, and serve the REST API, read-only MCP tools and the desk. Released as the attested image `ghcr.io/hupe1980/imsys-gwad`. [Build your own](site/content/guide/service-kit.md) |
| [desk](web/desk/) | The GWA desk in React and TypeScript, typed by the published OpenAPI document. |
| [smgw-sim](tools/smgw-sim/) | Tool: simulate the gateway: verify wake-ups, answer orders, read its commissioned DLMS or SML meter and deliver the values to its EMT. |
| [emt-sim](tools/emt-sim/) | Tool: simulate the external market participant that receives the gateway's signed, encrypted deliveries and shows their exact values. |
| [mme-sim](tools/mme-sim/) | Tool: simulate a German *moderne Messeinrichtung* (mME) with a cumulative energy register and local consumption history, over DLMS/COSEM or SML. |
| [schemas](schemas/) | The published OpenAPI document and event schemas. |
| [xtask](xtask/) | PKI fixtures and the checks behind the `just` recipes. |

## Libraries

| Crate | Responsibility |
| --- | --- |
| [mme](crates/mme/) | Meter register, bounded observations and consumption periods |
| [smgw-core](crates/smgw-core/) | Allocation-free TAF metering engines and wake-up parsing |
| [smgw-sec](crates/smgw-sec/) | Brainpool signatures and software or token-backed TLS identities |
| [smgw-lmn](crates/smgw-lmn/) | DLMS/COSEM, SML and OMS gas meter acquisition into TAF 15 |
| [smgw-cls](crates/smgw-cls/) | CLS sessions, IEC 61850, EEBUS controls and CLS.EEDI over MQTT |
| [smgw](crates/smgw/) | Gateway composition and wake-up verification |
| [smgw-wan](crates/smgw-wan/) | WAN-API 2.0.0 delivery orders and refusals, gateway state, [device information](site/content/guide/device-info.md), the administrator's wake-up and pinned callback exchange, INFO-REPORT sealing and opening |
| [gwa-events](crates/gwa-events/) | The desk's CloudEvents: type names, closed schemas, GDPR classification, typed data and a strict envelope. [Events and erasure](site/content/guide/events.md) |
| [gwa-service](crates/gwa-service/) | A desk's HTTP shell: problem details, the loopback guard, security headers, the desk's files, MCP tools from OpenAPI and RFC 9068 platform tokens. [Build your own administrator](site/content/guide/service-kit.md) |

The libraries build on Rust 1.90 (`gwa-events` on 1.85); `gwad` needs 1.94.

[REST API](site/content/guide/api.md) · [Platform accounts](site/content/guide/api.md#platform-accounts) · [Agents over MCP](site/content/guide/api.md#agents-over-mcp) · [Deploy, back up and restore](site/content/guide/operations.md)

[Developer guide](https://hupe1980.github.io/imsys/guide/) · [Build and preview the site](https://hupe1980.github.io/imsys/guide/development/#build-the-documentation) · [Changelog](CHANGELOG.md)

## Part of the Open Utility Stack

imsys is the platform for the smart-meter gateway administrator in the [Open Utility
Stack](https://hupe1980.github.io/open-utility-stack/), open source for energy, e-mobility
and telco. Its services are a reference implementation: run them as they are, or build
your own on `gwa-events`, `gwa-service`, `smgw`, `smgw-cls` and `smgw-wan`. It speaks the
stack's role contracts (`erasure@1`), so any system that speaks them can work beside it or
take its place. See the
[platforms](https://hupe1980.github.io/open-utility-stack/docs/platforms/) and the
[contracts](https://hupe1980.github.io/open-utility-stack/docs/contracts/).

Licensed under MIT OR Apache-2.0.
