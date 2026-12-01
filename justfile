# List the available recipes.
default:
    @just --list

# Apply Rust formatting across the workspace.
fmt:
    cargo fmt --all

# Check formatting, embedded library configurations and workspace lints.
lint:
    cargo fmt --all -- --check
    cargo check --locked -p mme -p smgw-core -p smgw-sec -p smgw --no-default-features
    cargo check --locked -p smgw-lmn --no-default-features --features acquisition
    cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
    uv run scripts/check-events.py
    uv run scripts/check-openapi.py
    cargo deny check
    just desk-check

# Run the workspace tests, including examples and doctests.
test:
    cargo test --locked --workspace --all-features --all-targets
    cargo test --locked --workspace --all-features --doc
    python3 scripts/check-wakeup-replay.py
    python3 scripts/check-services.py

# Build the GWA desk into web/desk/dist for `gwad ui --desk web/desk/dist`.
desk:
    cd web/desk && npm ci --ignore-scripts && npm run build

# Check the desk: generated API types current, types, lint, unit tests and build.
desk-check:
    cd web/desk && ([ -d node_modules ] || npm ci --ignore-scripts) && npm run check

# Run the desk with hot reload against a desk on 127.0.0.1:8080 (GWAD_URL overrides).
desk-dev:
    cd web/desk && ([ -d node_modules ] || npm ci --ignore-scripts) && npm run dev

# Regenerate the desk screenshots in site/static/img (Playwright and cwebp needed).
screenshots:
    python3 scripts/run-consoles.py --fleet -- node scripts/screenshots.cjs

# Run lint and tests together.
check: lint test

# Build and exercise the release archives, including local uncommitted changes.
packages:
    python3 scripts/check-packages.py --allow-dirty

# Run the GWA, gateway and meter as separate loopback processes.
services:
    python3 scripts/check-services.py

# Read a DLMS meter profile, backfill its missing slot and verify a conflicting replay.
dlms:
    cargo run --locked -p smgw-lmn --features simulator --example dlms_backfill

# Generate a fresh test PKI. The destination must be new.
pki directory="target/test-pki":
    cargo run --locked -p xtask -- gen-pki {{quote(directory)}}

[private]
_ensure-pki directory:
    @if [ ! -d {{quote(directory)}} ]; then just pki {{quote(directory)}}; fi

# Read the simulated 1250 W measurement through the authenticated gateway.
demo directory="target/test-pki": (_ensure-pki directory)
    cargo run --locked -p smgw-cls --features simulator --example mms_read -- {{quote(directory)}}

# Read the same meter with a file-backed key and a disposable PKCS#11 token.
token:
    python3 scripts/check-token.py

# Import the three daily FSCH tariff windows through the authenticated gateway.
tariff directory="target/test-pki": (_ensure-pki directory)
    cargo run --locked -p smgw-cls --features simulator,fsch-tariff --example mms_tariff -- {{quote(directory)}}

# Run a CLS.EEDI control, duplicate and state read through a private MQTT 5 broker.
eedi:
    #!/usr/bin/env bash
    set -eu
    cargo build --locked -p smgw-cls --features eedi --example eedi_control
    work=$(mktemp -d)
    trap 'rm -rf "$work"' EXIT
    cargo run --locked -p xtask -- gen-pki "$work/pki"
    python3 scripts/run-eedi.py -- cargo run --locked -p smgw-cls --features eedi --example eedi_control -- "$work/pki"

# Exercise the IEC 61850 and EEBUS bridge with in-memory peers.
bridge:
    cargo test --locked -p smgw-cls --features fnn-bridge --test lpc_bridge --test relay_bridge

# Verify the bundled wake-up fixture with OpenSSL and Rust.
wakeup:
    python3 scripts/check-wakeup-fixture.py
    cargo run --locked -p smgw --features wakeup-verify --example wakeup_verify -- --fixture

# Build and check the Zola site and Rust API documentation.
site:
    RUSTDOCFLAGS="-D warnings" scripts/build-site.sh
    python3 scripts/check-site.py

# Preview the guide with live reload and local Rust API references.
serve port="8000":
    RUSTDOCFLAGS="-D warnings" scripts/build-site.sh --serve {{quote(port)}}
