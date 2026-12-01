"""Exercise the GWA backend and two device simulators on loopback with a private, disposable PKI."""

from contextlib import ExitStack
import json
import os
import sys
import uuid
from pathlib import Path
from queue import Empty, Queue
import re
import select
import socket
import subprocess
import tempfile
from threading import Thread
from urllib.error import HTTPError
from urllib.request import Request, urlopen
import time

from commissioning import commission, leaf_pin, upsert, write_policy
from dispatch_fixture import api, submit as submit_read, until
from event_fixture import Subscriber, new_key, post
from service_build import build

ROOT = Path(__file__).resolve().parents[1]
AUTO = "127.0.0.1:0"


class Service:
    def __init__(self, stack, *args):
        self.name = Path(args[0]).name
        self.process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                        stdin=subprocess.DEVNULL, text=True, cwd=ROOT)
        stack.callback(self.stop)
        self.events = Queue()
        self.log = []
        self.reader = Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        with self.process.stdout as stream:
            for line in stream:
                self.log.append(line.rstrip())
                self.events.put(self.log[-1])
        self.events.put(None)

    def until(self, prefix):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            try:
                line = self.events.get(timeout=max(0, deadline - time.monotonic()))
            except Empty:
                break
            if line is None:
                break
            if line.startswith(prefix):
                return line[len(prefix):]
        raise RuntimeError(f"{self.name} did not report {prefix!r}: {self.log}")

    def finish(self, expected=0):
        status = self.process.wait(timeout=15)
        self.reader.join()
        if status != expected:
            raise RuntimeError(f"{self.name} exited {status}: {self.log}")

    def stop(self):
        if self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait()
        self.reader.join()


def address(text):
    host, port = text.split(":")
    if host != "127.0.0.1" or not 0 < int(port) <= 65535:
        raise ValueError(f"unexpected fixture address {text}")
    return host, int(port)


def check_profile(job, seconds, measured_offset=2):
    """DLMS rows carry a measurement two seconds after the grid time. SML rows do not."""
    job.finish()
    expected = [
        f"RECORD reference_utc={t} measured_utc={t + measured_offset} coefficient={12340 + t // 60} scale=-1 status=1"
        for t in seconds
    ]
    actual = [line for line in job.log if line.startswith("RECORD ")]
    if actual != expected or f"PROFILE records={len(expected)}" not in job.log:
        raise RuntimeError(f"unexpected profile: {job.log}")


def run(bins, work, stack):
    pki = work / "pki"
    subprocess.run([bins["xtask"], "gen-pki", pki], check=True)

    def meter(bind, history, delay=0, protocol="dlms"):
        child = Service(stack, bins["mme-sim"], "--listen", bind, "--history", history,
                        "--profile-delay-ms", str(delay), "--protocol", protocol)
        return child, child.until("LISTEN ")

    # Relay only the signed datagram. This allows the test to replay precisely the
    # accepted bytes after restart while leaving both TLS endpoints untouched.
    relay = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
    relay.bind(("127.0.0.1", 0))
    relay.settimeout(10)
    wakeup = f"127.0.0.1:{relay.getsockname()[1]}"
    prefix = uuid.uuid4().hex
    recipient = f"0e54535401{int(prefix[:12], 16) % 100_000_000:08x}"
    bundle = pki / "management/gwa"

    def command(*args, expected=0):
        result = subprocess.run([bins["gwad"], *args], text=True, capture_output=True,
                                cwd=ROOT, timeout=8)
        if result.returncode != expected:
            raise RuntimeError(f"gwad {args[0]} exited {result.returncode}: {result.stderr}")
        return result

    command("init")
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        callback = f"127.0.0.1:{reservation.getsockname()[1]}"
    other_pki = work / "other-pki"
    subprocess.run([bins["xtask"], "gen-pki", other_pki], check=True)
    other_bundle = other_pki / "management/gwa"
    bindings = [(recipient, "original", bundle), (recipient, "renewal", other_bundle)]
    policy = write_policy(work, [callback], bindings)
    os.environ["GWAD_PROVISIONING"] = str(policy)
    first_route = upsert(recipient, "Lab gateway", "original", callback, wakeup)
    initial = commission(bins["gwad"], work, [first_route], prefix + "-admit", "initial lab target")

    def submit(key, *options):
        output = command("submit", prefix + key, recipient, *options).stdout
        match = re.fullmatch(r"JOB id=([1-9][0-9]*) state=pending revision=1\n", output)
        if match is None:
            raise RuntimeError(f"unexpected submit result: {output}")
        return match[1]

    def job(job_id):
        child = Service(stack, bins["gwad"], "run", job_id)
        assert child.until("READY gwad tcp=") == callback
        datagram, _ = relay.recvfrom(256)
        return child, datagram

    def gateway(credentials=pki, lmn=None, protocol="dlms"):
        child = Service(stack, bins["smgw-sim"], "serve", credentials / "management/smgw",
                        work / "replay.redb", AUTO, callback, lmn or meter_address, recipient,
                        "--meter-protocol", protocol)
        return child, address(child.until("READY smgw-sim udp="))

    first_meter, meter_address = meter(AUTO, "gap", 1500)
    first_id = submit("initial")
    conflict = command("submit", prefix + "initial", recipient, "--window-start", "900", expected=1)
    if "already names a read" not in conflict.stderr:
        raise RuntimeError(f"expected an idempotency conflict: {conflict.stderr}")
    # Replace material behind the approved handle while keeping its original pin.
    wrong = json.loads(policy.read_text())
    wrong["bundles"][0]["path"] = str(other_bundle.relative_to(work))
    policy.write_text(json.dumps(wrong))
    mismatch = command("run", first_id, expected=1)
    if "identity" not in mismatch.stderr or select.select([relay], [], [], 0)[0]:
        raise RuntimeError(f"expected rejection before sending a wake-up: {mismatch.stderr}")
    write_policy(work, [callback], bindings)
    interrupted, first_packet = job(first_id)
    # Lookups and duplicate submissions are safe while another process owns dispatch.
    if first_id != submit("initial"):
        raise RuntimeError("duplicate submission created a second job")
    contender = command("run", first_id, expected=1)
    if "worker" not in contender.stderr.lower() or "READY" in contender.stdout:
        raise RuntimeError(f"expected a busy worker: {contender}")
    busy = command("supersede", first_id, "2", "--reason", "scheduled renewal", expected=1)
    if "worker" not in busy.stderr:
        raise RuntimeError("superseded a job during active dispatch")
    retire = work / "retire.manifest.json"
    retire.write_text(json.dumps([{"op": "retire", "recipient": recipient}]))
    retire_review = work / "retire.review.json"
    retire_review.write_text(command("inventory", "preview", retire).stdout)
    conflict = command("inventory", "apply", retire_review, prefix + "-busy", "--reason", "Removal", expected=1)
    assert "busy" in conflict.stderr
    device, udp = gateway()
    with socket.create_connection(address(callback), timeout=2):
        pass
    interrupted.until("gwad: gateway handshake rejected:")
    relay.sendto(first_packet, udp)
    first_meter.until("PROFILE-READ")
    interrupted.process.kill()
    interrupted.process.wait(timeout=3)
    if command("get", first_id).stdout != f"JOB id={first_id} state=pending revision=1\n":
        raise RuntimeError("interrupted job did not reopen as pending")
    # This read reached the meter before the GWA died. It may have taken effect.
    device.until("METER inserted=2 duplicates=0")
    resumed, packet = job(first_id)
    if int.from_bytes(packet[12:20], "little", signed=True) <= int.from_bytes(
        first_packet[12:20], "little", signed=True
    ):
        raise RuntimeError("resumed job reused an outgoing wake-up timestamp")
    relay.sendto(packet, udp)
    first_meter.until("PROFILE-READ")
    check_profile(resumed, [0, 1800])
    device.until("METER inserted=0 duplicates=2")
    completed = command("get", first_id).stdout
    if completed.splitlines() != resumed.log[resumed.log.index(f"JOB id={first_id} state=completed revision=1"):]:
        raise RuntimeError("persisted result differs from the authenticated read")
    if command("submit", prefix + "initial", recipient).stdout != completed:
        raise RuntimeError("resubmitting a completed request changed its outcome")
    # Reserve a TCP port to prove terminal run returns without binding it.
    with socket.socket() as busy:
        busy.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        busy.bind(address(callback))
        busy.listen()
        if command("run", first_id).stdout != completed:
            raise RuntimeError("terminal rerun changed the committed result")
    print(f"Resumed job {first_id} after killing gwad. Its two records survived reopen.", flush=True)

    failed_id = submit("outage")
    failed, packet = job(failed_id)
    relay.sendto(packet, udp)
    first_meter.until("PROFILE-READ")
    first_meter.stop()
    failed.finish(expected=1)
    if "gwad: gateway could not read its commissioned meter" not in failed.log:
        raise RuntimeError(f"expected an unavailable meter: {failed.log}")
    if command("get", failed_id).stdout.splitlines() != [
        f"JOB id={failed_id} state=failed revision=1", "ERROR meter-unavailable",
    ]:
        raise RuntimeError("authenticated outage was not preserved")
    print("Stopping the meter during its read recorded a terminal meter outage.", flush=True)

    filled_meter, _ = meter(meter_address, "filled")
    recovered_id = submit("backfill")
    recovered, packet = job(recovered_id)
    relay.sendto(packet, udp)
    check_profile(recovered, [0, 900, 1800])
    device.until("METER inserted=1 duplicates=2")
    print("Recovered slot 900 at 1235.5 Wh and retained both earlier readings.", flush=True)

    shifted_id = submit("shifted", "--window-start", "900")
    shifted, packet = job(shifted_id)
    relay.sendto(packet, udp)
    check_profile(shifted, [900, 1800])
    print("Read and persisted the commissioned window starting at UTC 900.", flush=True)

    device.stop()
    with socket.socket() as observer:
        observer.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        observer.bind(address(callback))
        observer.listen(1)
        observer.settimeout(0.3)
        restarted, udp = gateway()
        relay.sendto(packet, udp)
        reason = restarted.until("smgw-sim: wake-up rejected: ")
        if "timestamp already accepted" not in reason:
            raise RuntimeError(f"expected durable replay rejection: {reason}")
        try:
            connection, _ = observer.accept()
        except TimeoutError:
            pass
        else:
            connection.close()
            raise RuntimeError("replayed wake-up opened a management connection")
    print("Restarted the gateway and confirmed the replay opened no callback.")
    restarted.stop()

    # The same commissioned read with an SML meter and a gateway commissioned for SML.
    sml_meter, sml_address = meter(AUTO, "filled", protocol="sml")
    sml_gateway, sml_udp = gateway(lmn=sml_address, protocol="sml")
    sml_job, packet = job(submit("sml"))
    relay.sendto(packet, sml_udp)
    sml_meter.until("PROFILE-READ")
    check_profile(sml_job, [0, 900, 1800], measured_offset=0)
    sml_gateway.until("METER inserted=3 duplicates=0")
    sml_gateway.stop()
    sml_meter.stop()
    print("Read the same three quarter-hours from an SML meter through the GWA callback.")

    original = submit("rotation", "--window-start", "900")
    reason = 'renewal of "metering" leaf'
    replacement = upsert(recipient, "Lab gateway", "renewal", callback, wakeup)
    commission(bins["gwad"], work, [replacement], prefix + "-replace", reason)
    stale = command("run", original, expected=1)
    if "revision" not in stale.stderr or select.select([relay], [], [], 0)[0]:
        raise RuntimeError("stale route reached dispatch")
    # A committed request returns its exact receipt even after later revisions and lost material.
    policy.rename(work / "held.json")
    replay = command("inventory", "apply", work / (prefix + "-admit.review.json"),
                     prefix + "-admit", "--reason", "initial lab target")
    if json.loads(replay.stdout) != initial:
        raise RuntimeError("lost commissioning receipt after restart")
    (work / "held.json").rename(policy)
    action = ("supersede", original, "2", "--reason", reason)
    successor = command(*action).stdout
    match = re.fullmatch(rf"JOB id=([1-9][0-9]*) state=pending revision=2\nORIGIN predecessor={original}\n", successor)
    if match is None or command(*action).stdout != successor:
        raise RuntimeError("rollover did not return one linked successor")
    child_id = match[1]
    audit = command("get", original).stdout
    expected_audit = (f"JOB id={original} state=superseded revision=1\nROLLOVER successor={child_id} "
                      f"recipient={recipient} previous_pin={leaf_pin(bundle)} "
                      f"replacement_pin={leaf_pin(other_bundle)} reason={json.dumps(reason)}\n")
    if audit != expected_audit:
        raise RuntimeError(f"unexpected certificate rollover audit: {audit}")
    if command("run", original).stdout != audit:
        raise RuntimeError("running the retired job changed its result")
    rotated, packet = job(child_id)
    _, new_udp = gateway(other_pki)
    relay.sendto(packet, new_udp)
    check_profile(rotated, [900, 1800])
    if command(*action).stdout != command("get", child_id).stdout:
        raise RuntimeError("retry after completion changed the successor")
    print("Verified the linked rollover and read the original window with the replacement credentials.")

    assigned = command("grant", prefix + "-assigned", "viewer", recipient).stdout.strip()
    unassigned = command("grant", prefix + "-other", "viewer", "0e5453540000000001").stdout.strip()

    def read_desk(origin, path, credential):
        with urlopen(Request(origin + "api/v1/" + path, headers={
            "Authorization": "Bearer " + credential}), timeout=5) as response:
            return json.load(response)

    def start_desk_and_read():
        desk = Service(stack, bins["gwad"], "ui", AUTO)
        origin = desk.until("UI operator ")
        try:
            gateway_info = read_desk(origin, "gateways/" + recipient, assigned)
            history = gateway_info["history"]["revisions"]
            assert gateway_info["active"] and gateway_info["revision"] == 2
            assert [(r["revision"], r["pin"], r["receipt"]) for r in history] == [
                (2, leaf_pin(other_bundle), prefix + "-replace"),
                (1, leaf_pin(bundle), prefix + "-admit"),
            ]
            old_job = read_desk(origin, "reads/" + original, assigned)
            assert (old_job["revision"], old_job["pin"], old_job["successor"]) == (1, leaf_pin(bundle), child_id)
            for path in ("gateways/" + recipient, "reads/" + original):
                try:
                    read_desk(origin, path, unassigned)
                except HTTPError as err:
                    assert err.code == 404, (path, err.code)
                else:
                    raise AssertionError("unassigned viewer could inspect " + path)
            return gateway_info, old_job
        finally:
            desk.stop()

    # A desk may start read-only for a gateway whose provisioned socket is in use.
    # Its dispatch must fail before reserving a timestamp or sending a datagram.
    dispatcher = command("grant", prefix + "-dispatch", "dispatcher", recipient).stdout.strip()
    with socket.socket() as occupied:
        occupied.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        occupied.bind(address(callback))
        occupied.listen()
        desk = Service(stack, bins["gwad"], "ui", AUTO)
        origin = desk.until("UI operator ")
        try:
            headers = {"Authorization": "Bearer " + dispatcher, "Content-Type": "application/json"}
            pending = submit_read(origin, dispatcher, recipient, "listener-check", 2)["id"]
            try:
                urlopen(Request(origin + f"api/v1/reads/{pending}/dispatches", data=b'{"after":0}', headers=headers), timeout=5)
            except HTTPError as err:
                problem = json.load(err)
                assert err.code == 409 and err.headers["Content-Type"] == "application/problem+json"
                assert "listener unavailable" in problem["detail"] and err.headers["Location"] == f"/api/v1/reads/{pending}"
            else:
                raise AssertionError("dispatched without a bound listener")
            assert not read_desk(origin, "reads/" + pending, dispatcher)["attempts"]
            # REF-1 to REF-4 over REST: the reference identifies the read for this employee.
            reference = "order 2026-11-30/0173"
            first = submit_read(origin, dispatcher, recipient, reference, 2)
            assert first["client_reference"] == reference and first["state"] == "pending"
            assert submit_read(origin, dispatcher, recipient, reference, 2) == first
            submit_read(origin, dispatcher, recipient, reference, 2, window_start=900, status=422)
            body = {"client_reference": reference, "recipient": recipient, "revision": 2, "window_start": 0}
            api(origin, dispatcher, "v1/reads", body, 400)
            api(origin, dispatcher, "v1/reads", body, 400, {"Idempotency-Key": '"another"'})
            api(origin, dispatcher, "v1/reads", {**body, "client_reference": " padded"}, 400,
                {"Idempotency-Key": '" padded"'})
            with urlopen(origin + "api/v1/openapi.json", timeout=5) as document:
                assert json.load(document)["paths"]["/reads"]["post"]["operationId"] == "submitRead"
            assert not select.select([relay], [], [], 0)[0]
        finally:
            desk.stop()

    snapshot = start_desk_and_read()
    assert start_desk_and_read() == snapshot
    print("Restarted the operator desk and recovered scoped gateway history, receipts and the original job.")

    # Bind the household so the following reads report its metering point (033).
    metering_point = f"DE00{int(prefix[:12], 16):029d}"[:33]
    unit = f"unit-{prefix[:8]}"
    bound = command("installation", "set", recipient, "--metering-point", metering_point, "--unit", unit).stdout
    assert bound == f'INSTALLATION metering_point="{metering_point}"\nUNIT id="{unit}"\n', bound

    def start_desk(*options):
        process = Service(stack, bins["gwad"], "ui", AUTO, *options)
        return process, process.until("UI operator ")

    def kill(process):
        process.process.kill()
        process.process.wait(timeout=3)
        process.reader.join()

    def authorize(key, name):
        job_id = submit_read(origin, key, recipient, name, 2)["id"]
        api(origin, key, f"v1/reads/{job_id}/dispatches", {"after": 0}, 202)
        return job_id

    def monitor(job_id, state, timeout=25):
        return until(lambda: api(origin, assigned, f"v1/reads/{job_id}/dispatches/1"),
                     lambda receipt: receipt["state"] == state, timeout)

    def timestamp(datagram):
        return int.from_bytes(datagram[12:20], "little", signed=True)

    # Crash with one reserved read and one receipt waiting on the same recipient.
    desk, origin = start_desk()
    recovering = authorize(dispatcher, "crash-after-reservation")
    original_packet, _ = relay.recvfrom(256)
    assert monitor(recovering, "running")["attempts"] == 1
    waiting_grant = command("grant", prefix + "-waiting", "dispatcher", recipient).stdout.strip()
    waiting = authorize(waiting_grant, "crash-before-reservation")
    assert monitor(waiting, "queued")["attempts"] == 0
    kill(desk)
    command("revoke", prefix + "-waiting")
    command("grant", prefix + "-waiting", "dispatcher", recipient)
    desk, origin = start_desk()
    # A callback for the abandoned reservation can never settle the replacement.
    relay.sendto(original_packet, new_udp)
    receipt = monitor(waiting, "stopped")
    assert receipt["reason"] == "authority_changed" and receipt["attempts"] == 0
    new_packet, _ = relay.recvfrom(256)
    assert timestamp(original_packet) < timestamp(new_packet) <= int(time.time())
    assert api(origin, assigned, f"v1/reads/{recovering}")["state"] == "pending"
    relay.sendto(new_packet, new_udp)
    assert monitor(recovering, "completed")["attempts"] == 2
    detail = api(origin, assigned, f"v1/reads/{recovering}")
    assert [r["reference_utc"] for r in detail["records"]] == [0, 900, 1800]

    # The peer has started reading the meter; terminate before the reply can commit.
    filled_meter.stop()
    slow_meter, _ = meter(meter_address, "filled", 1500)
    interrupted_id = authorize(dispatcher, "crash-during-result")
    sent, _ = relay.recvfrom(256)
    relay.sendto(sent, new_udp)
    slow_meter.until("PROFILE-READ")
    kill(desk)
    desk, origin = start_desk()
    retry, _ = relay.recvfrom(256)
    assert timestamp(sent) < timestamp(retry) <= int(time.time())
    relay.sendto(retry, new_udp)
    assert monitor(interrupted_id, "completed")["attempts"] == 2
    assert len(api(origin, assigned, f"v1/reads/{interrupted_id}")["records"]) == 3
    print("Three process-kill boundaries preserved the reviewed receipt, original grant and one result.")

    slow_meter.until("PROFILE-READ")

    # SIGTERM stops admission but lets an already authenticated exchange finish.
    graceful_id = authorize(dispatcher, "graceful-shutdown")
    sent, _ = relay.recvfrom(256)
    relay.sendto(sent, new_udp)
    slow_meter.until("PROFILE-READ")
    desk.process.terminate()
    desk.finish()
    desk, origin = start_desk()
    assert monitor(graceful_id, "completed")["attempts"] == 1

    # Replacement or retirement during downtime stops the old receipt before a retry.
    changed = authorize(dispatcher, "crash-before-retirement")
    relay.recvfrom(256)
    kill(desk)
    commission(bins["gwad"], work, [{"op": "retire", "recipient": recipient}],
               prefix + "-retired", "Remove simulator")
    write_policy(work, [], [])
    desk, origin = start_desk()
    receipt = monitor(changed, "stopped")
    assert receipt["attempts"] == 1 and receipt["reason"] == "target_changed"
    assert not select.select([relay], [], [], 0)[0]
    desk.stop()

    # 033: the desk delivers the reads' outcomes to a subscriber and acts on a
    # signed erasure from another platform, refusing a forged one.
    keys = work / "keys"
    keys.mkdir()
    sender_key, subscriber_key = new_key(), new_key()
    (keys / "esales.whsec").write_text(sender_key + "\n")
    (keys / "meterstore.whsec").write_text(subscriber_key + "\n")
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        inbound = f"127.0.0.1:{reservation.getsockname()[1]}"
    sink = stack.enter_context(Subscriber(subscriber_key))
    write_policy(work, [], [], events={
        "source": "https://gwa.example/tenants/lab/imsys",
        "inbound": inbound,
        "senders": [{"name": "esales", "keys": ["keys/esales.whsec"]}],
        "subscribers": [{"name": "meterstore", "url": sink.url, "key": "keys/meterstore.whsec"}],
    })
    desk, origin = start_desk("--ops-listen", AUTO)
    completed = sink.wait(lambda e: e["id"] == f"read-{recovering}-completed")
    assert completed["type"] == "de.imsys.gateway.read.completed"
    assert (completed["dataclassification"], completed["dataregulation"], completed["datacategory"]) == \
        ("confidential", "GDPR", "standard")
    assert completed["data"]["metering_point"] == completed["partitionkey"] == metering_point
    assert completed["subject"] == completed["data"]["client_reference"] == "crash-after-reservation"
    assert len(completed["data"]["readings"]) == 3
    erasure = {
        "specversion": "1.0", "id": f"dsar-{prefix[:12]}", "type": "de.esales.party.erased",
        "source": "https://estate.example/tenants/lab/esales",
        "dataschema": "urn:open-utility-stack:erasure:1", "datacontenttype": "application/json",
        "time": "2026-11-30T09:30:00Z", "dataclassification": "confidential",
        "dataregulation": "GDPR", "datacategory": "standard",
        "traceparent": "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        "data": {"profile": "erasure@1", "subject": {"kind": "party", "id": "p-1", "scheme": "esales"},
                 "also_known_as": [{"kind": "unit", "id": unit}], "basis": "request",
                 "erased_at": "2026-11-30T09:30:00Z"},
    }
    events_url = f"http://{inbound}/events"
    assert post(events_url, new_key(), erasure)[0] == 401
    assert post(events_url, sender_key, erasure, int(time.time()) - 301)[0] == 401
    assert "metering_point" in command("get", recovering).stdout, "a refused erasure changed the read"
    assert post(events_url, sender_key, erasure) == (202, {"outcome": "anonymised"})
    assert post(events_url, sender_key, erasure) == (202, {"outcome": "duplicate"})
    assert "ERASED readings and metering point removed" in command("get", recovering).stdout
    assert command("installation", "get", recipient).stdout == "INSTALLATION none\n"
    # A shared test database may still deliver other runs' events; pick this erasure's.
    confirmed = sink.wait(lambda e: e["type"] == "de.imsys.erasure.confirmed"
                          and e["data"]["erasure"] == erasure["id"])
    assert confirmed["data"]["erasure"] == confirmed["causationid"] == erasure["id"]
    assert confirmed["data"]["outcome"] == "anonymised" and confirmed["traceparent"] == erasure["traceparent"]
    forwarded = sink.wait(lambda e: e["type"] == "de.imsys.metering-point.erased"
                          and e["data"]["subject"]["id"] == metering_point)
    assert forwarded["data"]["subject"] == {"kind": "metering-point", "id": metering_point}
    assert forwarded["data"]["also_known_as"] == [{"kind": "unit", "id": unit},
                                                  {"kind": "device", "id": recipient.lower()}]
    # OPS-1: probes and counts on their own listener, without personal data.
    # The listener is announced before the desk's own address.
    ops = next(line for line in desk.log if line.startswith("OPS ")).removeprefix("OPS ").removesuffix("metrics")
    with urlopen(ops + "readyz", timeout=5) as ready:
        assert ready.status == 200
    with urlopen(ops + "metrics", timeout=5) as scrape:
        assert scrape.headers["Content-Type"].startswith("application/openmetrics-text")
        metrics = scrape.read().decode()
    assert "gwad_database_up 1" in metrics and 'gwad_events_undelivered{subscriber="meterstore"}' in metrics
    for private in (recipient, metering_point, unit, prefix, "crash-after-reservation"):
        assert private not in metrics, f"{private} leaked into /metrics"
    listing = command("events", "list", "--limit", "1000").stdout
    assert f"id={confirmed['id']} " in listing and "pending=-" in listing, listing
    captured = work / "captured-events.json"
    captured.write_text(json.dumps(sink.seen))
    subprocess.run(["uv", "run", "--quiet", ROOT / "xtask/check-events.py", captured], check=True)
    desk.stop()
    print(f"Delivered {len(sink.seen)} signed events, refused a forged erasure and erased the household on a signed one.")

    # Twenty distinct recipient jobs share one callback owner. Withhold every
    # response so reaching four active exchanges and exceeding it are observable.
    serial = (int(prefix[:8], 16) % 5_000_000) * 20
    recipients = [f"0e54535402{serial + i:08x}" for i in range(20)]
    write_policy(work, [callback], [(r, "test", bundle) for r in recipients])
    commission(bins["gwad"], work, [upsert(r, f"Load {i}", "test", callback, wakeup)
               for i, r in enumerate(recipients)], prefix + "-load", "Dispatch capacity fixture")
    load_key = command("grant", prefix + "-load", "dispatcher", *recipients).stdout.strip()
    desk, origin = start_desk()
    jobs = [submit_read(origin, load_key, r, f"load-{i}", 1)["id"] for i, r in enumerate(recipients)]
    for job_id in jobs:
        api(origin, load_key, f"v1/reads/{job_id}/dispatches", {"after": 0}, 202)
    for _ in range(4):
        relay.recvfrom(256)
    assert not select.select([relay], [], [], 1)[0], "exceeded four simultaneous exchanges"
    active = api(origin, load_key, "v1/reads?dispatch_state=running")["reads"]
    assert len(active) == len({j["recipient"] for j in active}) == 4
    assert len(api(origin, load_key, "v1/reads?dispatch_state=queued")["reads"]) == 16
    kill(desk)
    command("revoke", prefix + "-load")
    print("Observed four active exchanges across twenty recipients with sixteen waiting.")


if __name__ == "__main__":
    if "GWAD_TEST_DATABASE_URL" not in os.environ and (ROOT / "target/db-url").is_file():
        # A database of its own in `just db-up`'s PostgreSQL: leftover receipts would change the run.
        os.environ["GWAD_TEST_DATABASE_URL"] = subprocess.check_output(
            [sys.executable, ROOT / "xtask/db.py", "fresh", "gwad_services"], text=True).strip()
    if "GWAD_TEST_DATABASE_URL" not in os.environ:
        sys.exit(subprocess.call([sys.executable, ROOT / "xtask/gwad-postgres.py", "--",
                                  sys.executable, __file__]))
    os.environ["GWAD_DATABASE_URL"] = os.environ["GWAD_TEST_DATABASE_URL"]
    binaries = build()
    with tempfile.TemporaryDirectory(prefix="smgw-services-") as directory, ExitStack() as cleanup:
        run(binaries, Path(directory), cleanup)
