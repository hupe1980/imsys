+++
title = "Build and troubleshoot"
description = "Diagnose fixture, handshake, and bridge errors. Build and preview the guide and all seven Rust API references locally."
weight = 7
+++

## Diagnose a failure

| Symptom | What to check |
| --- | --- |
| Fixture directory already exists | Run the simulator against the existing directory, or generate a fresh directory to renew all identities together. |
| Certificate verification failed | Check the validity period and the expected peer fingerprint in the same fixture manifest. The HAN, WAN proxy and management sessions have independent trust anchors. |
| Blocking meter read exceeds its response allowance | Reconnect and narrow the clock range or raise the per-GET allowance to include every response APDU header. For an encoded-value capacity error, check both scratch length and client response capacity, and follow the error’s reconnect flag. |
| Unknown CLS proxy route | Compare SNI with the provisioned proxy ID. An unknown route is rejected before any WAN connection opens. |
| No shared cipher or group | Check the OpenSSL library and provider linked by Rust. Run `cargo test --locked -p xtask --test transport` to exercise real handshakes. |
| Wake-up freshness or replay rejection | Use the trusted time of receipt for the recording and inspect packet ordering within the batch. For persistent verification, check the recipient’s history in the selected replay database. |
| Bridge reports an unavailable peer | Check the mapped device, direction and bindings. For LPP, confirm the peer advertises one matching writable production limit in watts. |

## Check the workspace

Run the Rust checks from the workspace root. The GWA tests start PostgreSQL through Docker or use a dedicated database supplied in `GWAD_TEST_DATABASE_URL`.

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features --all-targets
cargo test --locked --workspace --all-features --doc
```

Use `python3 scripts/check-packages.py --allow-dirty` to exercise the extracted release archives. The package examples require Python 3.11.4 or later, Mosquitto 2 with its clients and OpenSSL with Brainpool support. Check the embedded libraries with the bare-metal target.

```sh
rustup target add thumbv7em-none-eabihf
cargo check --locked -p mme -p smgw-core -p smgw-sec -p smgw-lmn -p smgw-cls --target thumbv7em-none-eabihf
```

## Check fleet dispatch

```sh
python3 scripts/run-consoles.py --fleet -- python3 scripts/check-fleet.py
```

The lab withholds one callback, measures 20 dispatch acknowledgments, and checks that another recipient can finish. It exercises receipt replay, retry exhaustion, revision changes and scoped access. Run `python3 scripts/check-services.py` to exercise daemon crashes and the four-exchange limit.

## Check the browser workflows

With Playwright installed for Node and its Chromium browser available, run the browser check against disposable services and PostgreSQL. Set `CHROME_PATH` to use a locally installed Chrome executable.

```sh
python3 scripts/run-consoles.py --fleet -- node scripts/check-consoles.cjs
```

Put `playwright` and `@axe-core/playwright` on `NODE_PATH`. The check covers the three roles, keyboard and phone layouts, and an axe scan of every desk view in light and dark. For organization sign-in, use the [Dex and HTTPS acceptance lab](../workforce/#run-the-acceptance-lab).

## Work on the desk

The desk is a React and TypeScript application in `web/desk/`, typed by the published OpenAPI document. Node 26 builds it; `cargo build` never needs Node.

```sh
gwad ui 127.0.0.1:8080          # a desk serving only the API
just desk-dev                   # hot reload on :5173, proxied to it
just desk-check                 # generated types, tsc, Biome, Vitest, build
just screenshots                # refresh site/static/img/desk-*.webp
```

After changing the OpenAPI document, run `npm run gen` in `web/desk/` and commit `src/api/schema.d.ts`; `just lint` fails while it is stale. The simulators keep a dependency-free page of their own in `tools/sim-console`. [Desk rules](https://github.com/hupe1980/imsys/blob/main/web/desk/README.md)

## Build the documentation

With Zola 0.23.6 installed, preview the guide and all seven Rust API references from the workspace root.

```sh
scripts/build-site.sh --serve 8000
```

Open `http://127.0.0.1:8000/`, or pass a different port to the script. The equivalent Just recipe is `just serve`. Zola reloads the browser when you edit a guide, template or stylesheet. After a Rust API change, press Ctrl-C and restart the preview to rebuild rustdoc.

Run `scripts/build-site.sh` followed by `python3 scripts/check-site.py` to check the publishable site in `target/site/`. [Core API](../../api/smgw_core/index.html) · [Security API](../../api/smgw_sec/index.html) · [LMN API](../../api/smgw_lmn/index.html) · [Gateway API](../../api/smgw/index.html) · [CLS API](../../api/smgw_cls/index.html) · [GWA API](../../api/gwa_core/index.html)
