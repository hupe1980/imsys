+++
title = "Build your own administrator"
description = "Wake a gateway and order a delivery with smgw-wan, then serve an API, MCP tools and platform tokens on gwa-service, the way gwad does."
weight = 15
+++

`gwad` is the reference administrator. Everything it does with a gateway, an HTTP client or an agent comes from the published crates, so a vendor or a regional operator can build its own desk on the same parts and keep its own store, workflow and screens.

| You need | Crate | Feature |
| --- | --- | --- |
| Wake a gateway, take its pinned callback, order a delivery | [`smgw-wan`](https://docs.rs/smgw-wan) `gwa`, `trigger` | `transport` |
| Read a gateway's state, system log and calibration log | `smgw-wan` `management` | `transport` |
| Open what the gateway delivers to its EMT | `smgw-wan` `emt` | `cms` |
| Problem details, the loopback guard, security headers, the desk's files | [`gwa-service`](https://docs.rs/gwa-service) | |
| Your read operations as MCP tools | `gwa-service` `mcp` | `mcp` |
| Platform tokens (RFC 9068), RFC 9728 metadata, `WWW-Authenticate` | `gwa-service` `oauth` | `oauth` |
| The CloudEvents your desk emits, typed and classified | [`gwa-events`](https://docs.rs/gwa-events) | `envelope` |

Your store, its grants and its outbox stay yours. `gwad` keeps them in PostgreSQL.

## Order a delivery

A `CallbackListener` takes the callbacks of every gateway that answers on one loopback address. A `CommissionedGateway` loads one gateway's credential bundle: your TLS identity, the pinned gateway certificate and your wake-up key. `order` signs a wake-up, waits for that gateway's authenticated callback and sends the order on it, all within 12 seconds.

```rust
use smgw_wan::{ProfileWindow, gwa::{CallbackListener, CommissionedGateway}, parse_recipient};
use smgw_wan::{transport::Answer, trigger::{Trigger, lab_profile}};

let listener = CallbackListener::bind("127.0.0.1:4060".parse()?).await?;
let gateway = CommissionedGateway::load("pki/management/gwa".as_ref(), parse_recipient("0e5453540000000001")?)?;
let order = Trigger::historic(lab_profile(), ProfileWindow::new(1_764_489_600)?);
match gateway.order(&listener, "127.0.0.1:4059".parse()?, unix_now, &order).await? {
    Answer::Accepted => { /* the gateway delivers to its EMT */ }
    Answer::Refused(refusal) => { /* VENDOR.EVENT.SUB, such as TST.1.0 */ }
}
```

The wake-up timestamp must increase for each gateway, because the gateway refuses a replay; keep the last one with the gateway's record. The values a gateway delivers go to its EMT and never pass the administrator (TR-03109-1 v2.0 §2.2.3).

## Read state and logs

`exchange` runs any request on the authenticated callback. `management::read_state` reads device information, clock, security module, firmware update and visible meters, all or nothing. `read_log` reads a log from a record number on, up to 2,000 entries a page.

```rust
use smgw_wan::{management::read_state, parse_recipient, logical_device};

let device = logical_device(&parse_recipient("0e5453540000000001")?);
match gateway.exchange(&listener, wakeup, unix_now, async |stream| read_state(stream, &device).await).await? {
    Ok(state) => println!("{} clock valid: {}", state.device.firmware, state.time_sync.valid),
    Err(refusal) => eprintln!("refused: {refusal}"),
}
```

## Serve an API

```sh
cargo run -p gwa-service --example hello
```

```text
/api/v1/meters/7         HTTP/1.1 200 OK  {"meter":7,"unit":"Wh","value":"1234.5"}
/api/v1/meters/8         HTTP/1.1 404 Not Found  {"detail":"No meter with this ID.",...}
/api/v1/meters/seven     HTTP/1.1 400 Bad Request  {"detail":"Invalid URL: Cannot parse `seven` to a `u32`",...}
/api/v1/meters/7         HTTP/1.1 403 Forbidden  {"detail":"Use the desk's own address.",...}
```

The example mounts one route under `/api`. A handler returns `Result<_, ApiError>`. `problem(status, detail)` gives the person at the desk one sentence. Add `.retry_after(seconds)` when repeating the same request will help, and `.location(uri)` when the client should inspect a resource first. The shell answers everything else as problem details too: a path that does not parse, an unknown route, a body over 4 KiB and a request naming another host.

`Desk::bind` takes a loopback address only. Terminate TLS in a proxy on the same host or in the same pod, as the [operations guide](../operations/) describes. Pass `Workforce { routes, origin }` to serve the organization's sign-in routes, and the guard then requires the HTTPS origin's host. Pass `DeskFiles::load(dir)` to serve a built single-page app beside the API.

## Serve your reads as MCP tools

Mark each read in your OpenAPI document with `x-mcp: {tool: list_gateways, level: read}`. `Tools::from_openapi` turns each into a tool: its parameters become the input schema and its `200` body the output schema. A call runs as a `GET` through your own API router with the caller's `Authorization` and `Cookie`. A tool and its REST route therefore answer the same and pass the same grant. A declaration on a write, at another level, or on a route your router does not serve stops the desk at start. Mount the result at `/mcp`. It serves stateless Streamable HTTP in JSON for MCP revisions 2026-07-28 and 2025-11-25.

```rust
use gwa_service::mcp::{Server, Tools};

let tools = Tools::from_openapi(&openapi, "/v1")?;
tools.verify(&api).await?;
let mcp = Server::new(tools, api.clone())
    .named("my-gwa", env!("CARGO_PKG_VERSION"), "Gateways and orders; people make every change.")
    .router(Some("https://desk.example"));
```

No model runs in the crate, and no tool changes anything.

## Accept platform tokens

`AccessTokens::load` reads one to four issuers from a JSON file (`{"issuers": [{"issuer": URL, "ca_file": PATH?}]}`) and fetches their keys through RFC 8414 or OpenID Connect discovery. `verify` checks an RFC 9068 access token: signature (RS256, PS256, ES256), `typ` `at+jwt`, issuer, an audience of your origin or `origin/mcp`, lifetime, and a client id. When a token names an unknown key ID, it refreshes the issuer's keys, at most every 15 seconds. Map the verified issuer and client to a role yourself; `gwad` binds them to accounts.

`protected_resource` serves RFC 9728 metadata for the API and for `/mcp`. The `challenge` middleware adds `WWW-Authenticate` with `resource_metadata` to every `401`. An MCP client then needs only your desk's URL to find the issuer. The HTTPS helpers (`https_client`, `get_json`, `load_keys`) are the ones an OpenID Connect sign-in uses too: no redirects, retries or proxy, short timeouts, bounded bodies and an optional private trust anchor.

Health probes, metrics and the database stay in your service. `gwad` serves its probes on a separate listener, so they never pass the desk's guard.
