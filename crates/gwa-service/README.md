# gwa-service

`gwa-service` is the HTTP shell of a smart meter gateway administrator's (GWA) desk, for teams building their own administrator. `gwad`, the imsys reference administrator, serves its REST API, MCP tools and browser desk through it. Bring an [axum](https://crates.io/crates/axum) `Router` for your API, and the shell answers like the desk does:

- **Problem details.** `Problem`, `problem`, `invalid` and `unavailable` answer RFC 9457 `application/problem+json` with `Retry-After` or `Location` when you set them. The `problems` layer turns the framework's own refusals into problem details too: an unparsable path or query, malformed JSON, a body over 4 KiB, an unknown path or method. A server error never carries internal text.
- **The guard.** `Desk::bind` refuses a non-loopback address, because your TLS proxy publishes the desk. Every request must name the desk's own host. 24 requests run at a time, and more get `429` with `Retry-After`. A request that takes 32 seconds gets `504`.
- **Headers.** A strict Content-Security-Policy (`script-src 'self'`, `connect-src 'self'`, `form-action 'none'`, `frame-ancestors 'none'`), `no-referrer`, `nosniff`, and `Cache-Control: no-store` on everything except hashed desk assets.
- **The desk's files.** `DeskFiles::load(dir)` reads a built single-page app once at start: regular files only, no symlinks, at most 16 MiB, `index.html` required. A request is an exact lookup, so no path reaches the file system. Files under `assets/` are cached immutably.
- **Sign-in.** `GET /desk.json` tells the browser whether to sign in with a bearer credential or through the organization's OpenID Connect routes, which you mount with `Workforce`.
- **MCP tools** (`mcp`). `Tools::from_openapi` turns every OpenAPI `GET` marked `x-mcp: {tool, level: read}` into a read-only tool, its parameters as the input schema and its `200` body as the output schema. A call runs through your own API router with the caller's credential, so a tool and its REST twin answer alike. A write, another level or an unrouted path stops the desk at start. Stateless Streamable HTTP, MCP 2026-07-28 and 2025-11-25.
- **Platform tokens** (`oauth`). `AccessTokens` validates RFC 9068 access tokens from one to four issuers: signature, `typ` `at+jwt`, issuer, audience, lifetime and client id, with key rotation picked up on an unknown key ID. `protected_resource` serves RFC 9728 metadata and `challenge` adds an RFC 6750 `WWW-Authenticate` to every `401`, so an MCP client finds the issuer from the desk's URL alone.

```rust
use axum::{Router, routing::get};
use gwa_service::Desk;

let api = Router::new().route("/v1/meters/{id}", get(meter));
Desk::bind("127.0.0.1:8080".parse()?)?
    .serve(api, Router::new(), None, None)
    .await?;
```

`cargo run -p gwa-service --example hello` serves one route and shows the shell answer it, refuse a malformed path and refuse another host, each as problem details.

With `oauth`, the issuer client speaks HTTPS through rustls on aws-lc-rs, the only rustls provider in the stack. Probes, metrics and the database stay in the service that owns them.

MSRV 1.90. [Build your own administrator](https://hupe1980.github.io/imsys/guide/service-kit/) · [API docs](https://docs.rs/gwa-service)

Licensed under MIT OR Apache-2.0.
