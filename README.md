# imsys

`imsys` is a Rust workspace for smart meter gateway administration. The administrator, `gwad`, stores commissioned gateway revisions and read jobs in PostgreSQL, and its desk lets dispatchers queue, dispatch and investigate meter reads. Two loopback simulators let you exercise the full exchange with fixture credentials.

<picture><source media="(prefers-color-scheme: dark)" srcset="site/static/img/desk-read-dark.webp"><img src="site/static/img/desk-read-light.webp" alt="The GWA desk showing read #1: the request, its completed dispatch receipt and the reservation that reached the meter" width="1280"></picture>

> **Experimental.** These are pre-1.0 releases. APIs can change. Test with your counterparties before production use.

| Part | Role |
| --- | --- |
| [gwad](services/gwad/) | The administrator: send a signed wake-up, collect a meter profile over the gateway’s authenticated callback, and serve the REST API and the desk. |
| [desk](desk/) | The GWA desk in React and TypeScript, typed by the published OpenAPI document. |
| [gwa-service](crates/gwa-service/) | The HTTP shell `gwad` is built on: problem details, the request guard, security headers and the desk's files. |
| [smgw-sim](tools/smgw-sim/) | Tool: simulate the gateway, verify wake-ups and read its commissioned DLMS or SML meter. |
| [mme-sim](tools/mme-sim/) | Tool: simulate a German *moderne Messeinrichtung* (mME) with a cumulative energy register and local consumption history, over DLMS/COSEM or SML. |

## Open the consoles

With Rust 1.94+, Node 26, Python 3, OpenSSL with Brainpool support and Docker running, start a disposable local session. It builds the desk on the way.

```sh
python3 scripts/run-consoles.py
```

Open the three private URLs printed in the terminal. Advance the register in **mME**, pause reception or inspect events in **SMGW**, and dispatch the pending read in **GWA**. You can close the tab after acceptance and reopen the read from the queue to inspect its receipt and readings. Ctrl-C removes the session and its database.

The desk adapts to a phone and follows the system's light or dark scheme. `just desk-dev` runs it with hot reload against a desk on `127.0.0.1:8080`. [Desk development](desk/README.md)

<picture><source media="(prefers-color-scheme: dark)" srcset="site/static/img/desk-queue-dark.webp"><img src="site/static/img/desk-queue-light.webp" alt="The read queue with status tabs, a recipient lookup and two reads of the demo gateway" width="1280"></picture>

Use `python3 scripts/run-consoles.py --fleet` for two independently commissioned gateways on one callback address. The demo signs in as `demo-dispatcher`. For a standalone GWA, grant each employee viewer or dispatcher access to their assigned recipients. [Operator setup](services/gwad/README.md) · [Organization sign-in and offboarding](site/content/guide/workforce.md)

## Run a gateway read

From the workspace root, with Rust 1.94 or later, Python 3, OpenSSL with Brainpool support and Docker running:

```sh
python3 scripts/check-services.py
```

The script provisions credentials, starts PostgreSQL and the three processes, and verifies interrupted reads and certificate rollover. Set `GWAD_TEST_DATABASE_URL` to use an existing dedicated test database. [Manual walkthrough](https://hupe1980.github.io/imsys/guide/services/)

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

[Developer guide](https://hupe1980.github.io/imsys/guide/) · [Build and preview the site](https://hupe1980.github.io/imsys/guide/development/#build-the-documentation) · [Roadmap](concepts/ROADMAP.md) · [Changelog](CHANGELOG.md)

Licensed under MIT OR Apache-2.0.
