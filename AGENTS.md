# AGENTS.md

Instructions for every coding agent, and every person, working in this repository. `README.md` says what imsys is, and `site/content/guide/` is the guide. Neither is repeated here.

## Ground rules

- **The gateway core stays heap-free and I/O-free.** `smgw-core`, `smgw-sec`, `smgw-lmn` (acquisition), `mme` and `gwa-events` build for `thumbv7em-none-eabihf` without an allocator. Time, sockets and files are inputs.
- **Values are exact.** A reading is `coefficient × 10^scale` and travels as an exact decimal; never round it or turn it into a float.
- **A failed import or read changes nothing.** Imports are all-or-nothing; a desk transaction commits the state and its event together.
- **The administrator never holds a meter value.** `gwad` orders a delivery; the gateway seals the values to its EMT (TR-03109-1 v2.0 §2.2.3). No API, event, log or desk view of `gwad` carries a reading.
- **`gwad` is the reference administrator.** What another administrator needs (the wake-up and callback exchange, the HTTP shell, MCP tools, token validation) belongs in a published crate; `gwad` keeps its store, workflow and desk.
- **Roles stay separate.** `services/` holds the product (`gwad`, on the `crates/gwa-service` kit, serving `web/desk/`); `tools/` holds the simulators and their shell. The meter simulator never links the gateway core, neither simulator links `gwad` or `gwa-service`, and the DLMS client and server features stay apart (`xtask/service_build.py` checks this).
- **Hard cuts are fine.** imsys is unreleased: no compatibility shims, SQL schemas are edited in place, and a fresh database is initialized with `gwad init`.
- **Never discard work you did not make.** Do not run `git checkout`, `restore`, `reset --hard`, `stash` or `clean` over changes you have not read.

## Never touch without a person's explicit request

- Wake-up signing and replay state: `crates/smgw/src/wakeup/`, `crates/smgw-sec`.
- Callback pinning, TLS identities, INFO-REPORT sealing and the provisioning policy loader: `crates/smgw-wan/src/transport.rs`, `crates/smgw-wan/src/gwa.rs`, `crates/smgw-wan/src/emt.rs`, `services/gwad/src/commission.rs`.
- Access control, grants and token validation: `services/gwad/src/store/access.rs`, `services/gwad/src/workforce/`, `crates/gwa-service/src/oauth.rs`.
- Erasure and the inbound event checks: `services/gwad/src/events/`.
- Keys, PKI fixtures and published test vectors.

## Stack rules

imsys is the metering point operator specialist of the open utility stack, and its conventions apply:

- **D-023.** imsys publishes `gwa-events` (types, schema URIs and typed data; the envelope behind the `envelope` feature) and `gwa-service` (the HTTP shell). Delivery, the outbox and the daemon stay in `gwad`.
- **CE-1–CE-12** for every CloudEvent: the catalogue in `services/gwad/src/events.rs` sets `dataschema` and classification. Schemas under `schemas/events/v1/` are closed and versioned in the path.
- **G2, G7, G8.** Consumers route by `dataschema`; personal data is classified `confidential`/GDPR; inbound events are accepted only with a configured sender's Standard Webhooks signature, and `erasure@1` is acted on.
- **No AI in the BSI scope.** No model anywhere, and nothing on a control or metering path behind MCP. `gwad --mcp` serves only the operations `x-mcp` levels `read`, to viewers (employees or platform accounts). A platform account's own `limit` order is dispatched at once; no other account order is, and no account supersedes.

## Build and test

```sh
just doctor      # what this machine lacks, with the fix
just demo        # seeded desk, two gateways and meters; just demo-down after a hard kill
just dev         # the same from source with the desk on hot reload, on the just db-up database
just lint        # fmt, bare-metal checks, clippy, event and OpenAPI contracts, cargo deny, desk check
just test        # workspace tests (db-up, GWAD_TEST_DATABASE_URL or a container), wake-up replay, services
just ci          # lint, test, examples and site
GWAD_WRITE_EXAMPLES=1 cargo test -p gwad published_examples   # after changing an event payload
cd web/desk && npm run gen                                    # after changing the OpenAPI document
```

Run the focused tests for what you changed, then `just lint` and `just test`. Do not create commits or branches unless asked.

## Comments and docs

- Comment the reason the code cannot state itself: a constraint, a regulation or a workaround.
- Docs state the current truth. No history, no backlog.
- `concepts/` and `specs/` are local and gitignored, so tracked files never link into them.
