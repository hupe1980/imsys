# imsys

> **Experimental.** These are pre-1.0 releases. APIs can change. Test with your counterparties before production use.

`imsys` is a Rust workspace for smart meter gateway administration. The administrator, `gwad`, stores commissioned gateway revisions and read jobs in PostgreSQL, and its desk lets dispatchers queue, dispatch and investigate meter reads. Two loopback simulators let you exercise the full exchange with fixture credentials.

<picture><source media="(prefers-color-scheme: dark)" srcset="site/static/img/desk-read-dark.webp"><img src="site/static/img/desk-read-light.webp" alt="The GWA desk showing read #1: the request, its completed dispatch receipt and the reservation that reached the meter" width="1280"></picture>

## Quick start

```sh
just doctor      # what is missing, with the fix
just demo        # the seeded desk, two simulated gateways and their meters; Ctrl-C stops it
```

Open the three private links it prints. Advance the register in **mME**, pause reception or inspect events in **SMGW**, and dispatch the pending read in **GWA** as `demo-dispatcher`. The two gateways read their meters over DLMS and SML and call one GWA listener. `just demo-down` removes what a killed demo left behind.

<picture><source media="(prefers-color-scheme: dark)" srcset="site/static/img/desk-queue-dark.webp"><img src="site/static/img/desk-queue-light.webp" alt="The read queue with status tabs, a recipient lookup and two reads of the demo gateway" width="1280"></picture>

| Command | Does |
| --- | --- |
| `just dev` | The same estate from source, with the desk on hot reload, on the `just db-up` database |
| `just db-up` | A loopback PostgreSQL that `test` and `dev` use; `just db-down` removes it |
| `just fmt`, `just lint`, `just test` | Format; lint, contracts and the desk check; every test including the three-process run |
| `just ci` | Lint, tests, examples and the site, as CI runs them |

For a standalone GWA, grant each employee viewer or dispatcher access to their recipients. [Operator setup](services/gwad/README.md) · [Organization sign-in](site/content/guide/workforce.md) · [Desk development](web/desk/README.md)

| Part | Role |
| --- | --- |
| [gwad](services/gwad/) | The administrator: send a signed wake-up, collect a meter profile over the gateway’s authenticated callback, and serve the REST API and the desk. |
| [desk](web/desk/) | The GWA desk in React and TypeScript, typed by the published OpenAPI document. |
| [gwa-service](crates/gwa-service/) | The HTTP shell `gwad` is built on: problem details, the request guard, security headers and the desk's files. |
| [smgw-sim](tools/smgw-sim/) | Tool: simulate the gateway, verify wake-ups and read its commissioned DLMS or SML meter. |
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
| [gwa-core](crates/gwa-core/) | Administrator-side dispatch, profile reads and [device-information verification](site/content/guide/device-info.md) |
| [gwa-events](crates/gwa-events/) | The desk's CloudEvents catalogue: type names, closed schema URIs and GDPR classification. [Events and erasure](site/content/guide/events.md) |

The GWA desk `gwad` serves a [REST API](site/content/guide/api.md) with a published OpenAPI document, idempotent read submission and operations probes.

[Developer guide](https://hupe1980.github.io/imsys/guide/) · [Build and preview the site](https://hupe1980.github.io/imsys/guide/development/#build-the-documentation) · [Changelog](CHANGELOG.md)

Licensed under MIT OR Apache-2.0.
