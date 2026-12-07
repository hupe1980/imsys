"""Drill the backup and restore runbook against a disposable PostgreSQL (SR-010 of 037).

Back up with pg_dump, accept a signed erasure, restore into a fresh database
and show what the runbook says: the restore brings the erased household back,
the sender's redelivery erases it again under a fresh event id, and gwad
serves the restored database.
"""

from contextlib import contextmanager
import json
import os
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from urllib.request import urlopen

from event_fixture import new_key, post
from gwad_postgres import disposable_server

ROOT = Path(__file__).resolve().parents[1]
GATEWAY = "0e5453540000000001"
POINT = "DE0001234567890123456789012345678"
ERASURE = {
    "specversion": "1.0", "id": "dsar-restore-drill", "type": "de.esales.party.erased",
    "source": "https://estate.example/tenants/lab/esales",
    "dataschema": "urn:open-utility-stack:erasure:1", "datacontenttype": "application/json",
    "time": "2026-11-30T09:30:00Z", "dataclassification": "confidential",
    "dataregulation": "GDPR", "datacategory": "standard",
    "data": {"profile": "erasure@1", "subject": {"kind": "party", "id": "p-1", "scheme": "esales"},
             "also_known_as": [{"kind": "metering-point", "id": POINT}], "basis": "request",
             "erased_at": "2026-11-30T09:30:00Z"},
}


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def erased_ids(listing):
    return {field.split("=", 1)[1] for line in listing.splitlines()
            if "type=de.imsys.metering-point.erased" in line
            for field in line.split() if field.startswith("id=")}


def main():
    subprocess.run(["cargo", "build", "--locked", "--quiet", "-p", "gwad"], cwd=ROOT, check=True)
    gwad = ROOT / "target/debug/gwad"
    with disposable_server() as (container, url), tempfile.TemporaryDirectory() as work:
        def run(database_url, *args):
            done = subprocess.run([gwad, *args], capture_output=True, text=True,
                                  env={**os.environ, "GWAD_DATABASE_URL": database_url})
            assert done.returncode == 0, (args, done.stderr)
            return done.stdout

        def in_container(*args, stdin=None):
            return subprocess.run(["docker", "exec", "-i", container, *args, "-U", "postgres"],
                                  input=stdin, capture_output=True, check=True).stdout

        # The sender's key and an inbound listener, as the events guide configures them.
        key = new_key()
        (Path(work) / "esales.whsec").write_text(key + "\n")
        inbound = f"127.0.0.1:{free_port()}"
        policy = Path(work) / "provisioning.json"
        policy.write_text(json.dumps({"listeners": [], "bundles": [], "events": {
            "source": "https://gwa.example/tenants/lab/imsys", "inbound": inbound,
            "senders": [{"name": "esales", "keys": ["esales.whsec"]}], "subscribers": []}}))

        @contextmanager
        def desk(database_url):
            ops = free_port()
            process = subprocess.Popen(
                [gwad, "ui", "127.0.0.1:0", "--ops-listen", f"127.0.0.1:{ops}"],
                env={**os.environ, "GWAD_DATABASE_URL": database_url,
                     "GWAD_PROVISIONING": str(policy)},
                stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
            try:
                for _ in range(100):
                    try:
                        with urlopen(f"http://127.0.0.1:{ops}/readyz", timeout=1) as ready:
                            if ready.status == 200:
                                break
                    except OSError:
                        time.sleep(0.1)
                else:
                    process.kill()
                    sys.exit("gwad did not serve the database: " + process.communicate()[1])
                yield
            finally:
                process.kill()
                process.wait()

        run(url, "init")
        # A bare inventory row: commissioning needs the PKI fixture, and the drill is
        # about the database, not the gateway.
        in_container("psql", "--dbname=gwad", "--quiet", "--command",
                     f"INSERT INTO gwad.gateways (recipient) VALUES ('\\x{GATEWAY}')")
        run(url, "installation", "set", GATEWAY, "--metering-point", POINT, "--unit", "hp-1")

        dump = in_container("pg_dump", "--format=custom", "--dbname=gwad")
        with desk(url):
            assert post(f"http://{inbound}/events", key, ERASURE) == (202, {"outcome": "anonymised"})
        assert run(url, "installation", "get", GATEWAY).strip() == "INSTALLATION none"

        in_container("createdb", "gwad_restored")
        in_container("pg_restore", "--no-owner", "--exit-on-error", "--dbname=gwad_restored",
                     stdin=dump)
        in_container("psql", "--quiet", "--set=ON_ERROR_STOP=1", "--dbname=gwad_restored",
                     stdin=(ROOT / "deploy/after-restore.sql").read_bytes())
        restored = url.replace("/gwad?", "/gwad_restored?")
        assert POINT in run(restored, "installation", "get", GATEWAY), \
            "the restore brings back what was erased after the backup"

        with desk(restored):
            # The sender redelivers; the restored inbox no longer knows the request.
            assert post(f"http://{inbound}/events", key, ERASURE) == (202, {"outcome": "anonymised"})
        assert run(restored, "installation", "get", GATEWAY).strip() == "INSTALLATION none"
        before = erased_ids(run(url, "events", "list"))
        after = erased_ids(run(restored, "events", "list"))
        assert len(before) == len(after) == 1 and before != after, \
            "the replayed erasure must not reuse an event id consumers already saw"
    print("Restored the backup, erased the household again on redelivery and served it.")


if __name__ == "__main__":
    main()
