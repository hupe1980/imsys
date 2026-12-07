# List the available recipes.
default:
    @just --list

# Say what this machine is missing, with the fix for each.
doctor:
    python3 xtask/doctor.py

# Start the seeded desk with two simulated gateways and print the links. Ctrl-C stops it.
demo:
    python3 xtask/run-consoles.py --fleet --demo

# Remove what an interrupted demo left: its database container and target/demo.
demo-down:
    #!/usr/bin/env bash
    set -eu
    ids=$(docker ps -aq --filter label=imsys.demo)
    if [ -n "$ids" ]; then docker rm -f $ids >/dev/null; fi
    rm -rf target/demo
    echo "Demo removed."

# Run the seeded estate from source with the desk on hot reload, on the db-up database.
dev: db-up
    python3 xtask/run-consoles.py --fleet --dev

# Start the local development PostgreSQL (loopback only) and print its URL.
db-up:
    @python3 xtask/db.py up

# Remove the local development PostgreSQL.
db-down:
    @python3 xtask/db.py down

# Apply Rust and desk formatting.
fmt:
    cargo fmt --all
    cd web/desk && npm run format

# Check formatting, embedded library configurations, lints, contracts, pinned actions, dependencies and the desk.
lint:
    cargo fmt --all -- --check
    cargo check --locked -p mme -p smgw-core -p smgw-sec -p smgw --no-default-features
    cargo check --locked -p smgw-lmn --no-default-features --features acquisition
    cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
    uv run xtask/check-events.py
    uv run xtask/check-openapi.py
    python3 xtask/check-workflows.py
    cargo deny check
    just desk-check

# Run the workspace tests, doctests, wake-up replay and the three-process run (in db-up's PostgreSQL if running).
test:
    #!/usr/bin/env bash
    set -eu
    if [ -z "${GWAD_TEST_DATABASE_URL:-}" ] && [ -f target/db-url ]; then
        export GWAD_TEST_DATABASE_URL=$(python3 xtask/db.py fresh gwad_test)
    fi
    cargo test --locked --workspace --all-features --all-targets
    cargo test --locked --workspace --all-features --doc
    python3 xtask/check-wakeup-replay.py
    python3 xtask/check-services.py
    python3 xtask/check-restore.py

# Run the examples CI runs.
examples:
    #!/usr/bin/env bash
    set -eu
    for source in crates/smgw-core/examples/*.rs; do
        cargo run --locked -q -p smgw-core --example "$(basename "$source" .rs)"
    done
    just dlms
    just mms
    just wakeup
    cargo run --locked -q -p smgw-cls --no-default-features --example relay_tariff
    cargo run --locked -q -p gwa-events --features envelope --example envelope

# Everything CI runs that needs no system package beyond `just doctor`'s.
ci: lint test examples site

# Build the GWA desk into web/desk/dist for `gwad ui --desk web/desk/dist`.
desk:
    cd web/desk && npm ci --ignore-scripts && npm run build

# Check the desk: generated API types current, types, lint, unit tests and build.
desk-check:
    cd web/desk && ([ -d node_modules ] || npm ci --ignore-scripts) && npm run check

# Run only the desk with hot reload against a gwad on 127.0.0.1:8080 (GWAD_URL overrides).
desk-dev:
    cd web/desk && ([ -d node_modules ] || npm ci --ignore-scripts) && npm run dev

# Regenerate the desk screenshots in site/static/img (Playwright and cwebp needed).
screenshots:
    python3 xtask/run-consoles.py --fleet -- node xtask/screenshots.cjs

# Build and exercise the release archives, including local uncommitted changes.
packages:
    python3 xtask/check-packages.py --allow-dirty

# Run the GWA, gateway and meter as separate loopback processes.
services:
    python3 xtask/check-services.py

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
mms directory="target/test-pki": (_ensure-pki directory)
    cargo run --locked -p smgw-cls --features simulator --example mms_read -- {{quote(directory)}}

# Read the same meter with a file-backed key and a disposable PKCS#11 token.
token:
    python3 xtask/check-token.py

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
    python3 xtask/run-eedi.py -- cargo run --locked -p smgw-cls --features eedi --example eedi_control -- "$work/pki"

# Exercise the IEC 61850 and EEBUS bridge with in-memory peers.
bridge:
    cargo test --locked -p smgw-cls --features fnn-bridge --test lpc_bridge --test relay_bridge

# Verify the bundled wake-up fixture with OpenSSL and Rust.
wakeup:
    python3 xtask/check-wakeup-fixture.py
    cargo run --locked -p smgw --features wakeup-verify --example wakeup_verify -- --fixture

# Build and check the Zola site and Rust API documentation.
site:
    RUSTDOCFLAGS="-D warnings" xtask/build-site.sh
    python3 xtask/check-site.py

# Preview the guide with live reload and local Rust API references.
serve port="8000":
    RUSTDOCFLAGS="-D warnings" xtask/build-site.sh --serve {{quote(port)}}
