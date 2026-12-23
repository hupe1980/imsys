"""Exercise the GWA backend, the gateway and meter simulators and the EMT on loopback with a
private, disposable PKI."""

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
from dispatch_fixture import api, submit as submit_order, until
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

    def lines(self, count):
        """The next `count` lines, which must already be on their way."""
        taken = []
        while len(taken) < count:
            line = self.events.get(timeout=15)
            if line is None:
                raise RuntimeError(f"{self.name} stopped: {self.log}")
            taken.append(line)
        return taken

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


def deliveries(emt):
    """Every delivery the EMT reported: (header without the duplicate flag, records, flag)."""
    found = []
    for i, line in enumerate(emt.log):
        if line.startswith("RECEIVED gateway="):
            head, flag = line.rsplit(" duplicate=", 1)
            count = int(re.search(r" records=(\d+)", head)[1])
            found.append((head, tuple(emt.log[i + 1:i + 1 + count]), flag == "true"))
    return found


def delivered(emt, seconds, measured_offset=2, duplicate=None):
    """The EMT's next delivery, with exact values. DLMS rows carry a measurement two
    seconds after the grid time. SML rows do not. The EMT keeps a delivery once by its
    content: only the first of identical deliveries is new (SR-003)."""
    header = emt.until("RECEIVED gateway=")
    count = int(re.search(r" records=(\d+) ", header)[1])
    expected = [
        f"RECORD reference_utc={t} measured_utc={t + measured_offset} coefficient={12340 + t // 60} scale=-1 status=1"
        for t in seconds
    ]
    records = emt.lines(count)
    if records != expected:
        raise RuntimeError(f"unexpected delivery: {emt.log}")
    head, flag = ("RECEIVED gateway=" + header).rsplit(" duplicate=", 1)
    same = [d for d in deliveries(emt) if d[:2] == (head, tuple(records))]
    if [d[2] for d in same] != [False] + [True] * (len(same) - 1):
        raise RuntimeError(f"the EMT kept identical deliveries more than once: {same}")
    if duplicate is not None and (flag == "true") != duplicate:
        raise RuntimeError(f"expected duplicate={duplicate}: {header}")


def accepted(job):
    """`gwad run` reports the gateway's acceptance and never a value (TR-03109-1 §2.2.3)."""
    job.finish()
    if not any(re.fullmatch(r"ORDER id=\d+ kind=\w+ state=accepted revision=\d+", l) for l in job.log):
        raise RuntimeError(f"order not accepted: {job.log}")
    if any(l.startswith(("RECORD", "PROFILE")) for l in job.log):
        raise RuntimeError(f"values reached the administrator: {job.log}")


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
    # The metering data system the gateway delivers to; the only holder of values.
    emt = Service(stack, bins["emt-sim"], "serve", pki / "delivery/emt", AUTO, recipient)
    emt_address = emt.until("READY emt-sim tcp=")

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
        match = re.fullmatch(r"ORDER id=([1-9][0-9]*) kind=historic state=pending revision=1\n", output)
        if match is None:
            raise RuntimeError(f"unexpected submit result: {output}")
        return match[1]

    def job(job_id):
        child = Service(stack, bins["gwad"], "run", job_id)
        assert child.until("READY gwad tcp=") == callback
        datagram, _ = relay.recvfrom(256)
        return child, datagram

    def gateway(credentials=pki, lmn=None, protocol="dlms"):
        # The management identity rolls over; the delivery identity stays with the EMT's commissioning.
        child = Service(stack, bins["smgw-sim"], "serve", credentials / "management/smgw",
                        pki / "delivery/smgw", work / "replay.redb", AUTO, callback,
                        lmn or meter_address, emt_address, recipient, "--meter-protocol", protocol)
        return child, address(child.until("READY smgw-sim udp="))

    first_meter, meter_address = meter(AUTO, "gap", 1500)
    first_id = submit("initial")
    conflict = command("submit", prefix + "initial", recipient, "--window-start", "900", expected=1)
    if "already names an order" not in conflict.stderr:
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
        raise RuntimeError("duplicate submission created a second order")
    contender = command("run", first_id, expected=1)
    if "worker" not in contender.stderr.lower() or "READY" in contender.stdout:
        raise RuntimeError(f"expected a busy worker: {contender}")
    busy = command("supersede", first_id, "2", "--reason", "scheduled renewal", expected=1)
    if "worker" not in busy.stderr:
        raise RuntimeError("superseded an order during active dispatch")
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
    if command("get", first_id).stdout != f"ORDER id={first_id} kind=historic state=pending revision=1\n":
        raise RuntimeError("interrupted order did not reopen as pending")
    # This order reached the meter before the GWA died. The gateway delivered to the
    # EMT; only its answer to the GWA was lost.
    device.until("METER inserted=2 duplicates=0")
    delivered(emt, [0, 1800])
    resumed, packet = job(first_id)
    if int.from_bytes(packet[12:20], "little", signed=True) <= int.from_bytes(
        first_packet[12:20], "little", signed=True
    ):
        raise RuntimeError("resumed order reused an outgoing wake-up timestamp")
    relay.sendto(packet, udp)
    first_meter.until("PROFILE-READ")
    accepted(resumed)
    device.until("METER inserted=0 duplicates=2")
    delivered(emt, [0, 1800], duplicate=True)
    completed = command("get", first_id).stdout
    if completed.splitlines() != resumed.log[resumed.log.index(f"ORDER id={first_id} kind=historic state=accepted revision=1"):]:
        raise RuntimeError("persisted outcome differs from the gateway's answer")
    if command("submit", prefix + "initial", recipient).stdout != completed:
        raise RuntimeError("resubmitting a completed request changed its outcome")
    # Reserve a TCP port to prove terminal run returns without binding it.
    with socket.socket() as busy:
        busy.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        busy.bind(address(callback))
        busy.listen()
        if command("run", first_id).stdout != completed:
            raise RuntimeError("terminal rerun changed the committed result")
    print(f"Resumed order {first_id} after killing gwad. The EMT recognised the re-delivery of its two records.", flush=True)

    failed_id = submit("outage")
    failed, packet = job(failed_id)
    relay.sendto(packet, udp)
    first_meter.until("PROFILE-READ")
    first_meter.stop()
    failed.finish(expected=1)
    if "gwad: the gateway refused the order (TST.1.0)" not in failed.log:
        raise RuntimeError(f"expected an unavailable meter: {failed.log}")
    if command("get", failed_id).stdout.splitlines() != [
        f"ORDER id={failed_id} kind=historic state=failed revision=1",
        "REFUSED reason=meter-unavailable refusal=TST.1.0",
    ]:
        raise RuntimeError("authenticated outage was not preserved")
    print("Stopping the meter during its read recorded the gateway's refusal.", flush=True)

    filled_meter, _ = meter(meter_address, "filled")
    recovered_id = submit("backfill")
    recovered, packet = job(recovered_id)
    relay.sendto(packet, udp)
    accepted(recovered)
    device.until("METER inserted=1 duplicates=2")
    delivered(emt, [0, 900, 1800])
    print("The EMT received slot 900 at 1235.5 Wh with both earlier readings.", flush=True)

    shifted_id = submit("shifted", "--window-start", "900")
    shifted, packet = job(shifted_id)
    relay.sendto(packet, udp)
    accepted(shifted)
    delivered(emt, [900, 1800])
    print("Ordered the window starting at UTC 900; the gateway delivered it to the EMT.", flush=True)

    # 040: the same callback carries the administrator's reads of the gateway itself.
    for option, kind in [("--state", "state"), ("--system-log", "system_log"),
                         ("--calibration-log", "calibration_log")]:
        output = command("submit", prefix + kind, recipient, option).stdout
        read_id = re.fullmatch(rf"ORDER id=([1-9][0-9]*) kind={kind} state=pending revision=1\n", output)[1]
        reading, packet = job(read_id)
        relay.sendto(packet, udp)
        reading.finish()
        assert f"ORDER id={read_id} kind={kind} state=completed revision=1" in reading.log, reading.log
    command("submit", prefix + "no-window", recipient, "--state", "--window-start", "900", expected=1)
    print("Read the gateway's state and both logs over the WAN-API on its pinned callback.", flush=True)

    # 043: a limit completes on the device's confirmation in the gateway's log, and a lift ends it.
    site = f"DE01{int(prefix[:12], 16):029d}"[:33]
    command("installation", "set", recipient, "--metering-point", site, "--control-path", "box")

    def limit(name, *asked):
        output = command("submit", prefix + name, recipient, "--limit", "consumption", *asked).stdout
        order = re.match(r"ORDER id=([1-9][0-9]*) kind=limit state=pending revision=1\n", output)[1]
        running, packet = job(order)
        relay.sendto(packet, udp)
        running.finish()
        return order, command("get", order).stdout

    command("submit", prefix + "no-duration", recipient, "--limit", "consumption", "4200", expected=1)
    capped, evidence = limit("control-test", "4200", "--duration", "900", "--test")
    assert "state=completed" in evidence and "ENDED" not in evidence, evidence
    sent, answered = (int(re.search(rf"{word} sequence=(\d+) at=", evidence)[1]) for word in ("SENT", "ANSWERED"))
    assert sent < answered, evidence
    limit("control-lift", "none")
    evidence = command("get", capped).stdout
    assert "ENDED reason=lifted" in evidence, evidence
    # Erasing the household takes the limits and their events with it.
    command("erase", "metering-point", site, "--basis", "request")
    assert "LIMIT" not in command("get", capped).stdout
    print("Limited a device through the gateway, proved it from the gateway's log and lifted the limit.", flush=True)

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
    accepted(sml_job)
    sml_gateway.until("METER inserted=3 duplicates=0")
    delivered(emt, [0, 900, 1800], measured_offset=0)
    sml_gateway.stop()
    sml_meter.stop()
    print("Delivered the same three quarter-hours from an SML meter to the EMT.")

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
    match = re.fullmatch(rf"ORDER id=([1-9][0-9]*) kind=historic state=pending revision=2\nORIGIN predecessor={original}\n", successor)
    if match is None or command(*action).stdout != successor:
        raise RuntimeError("rollover did not return one linked successor")
    child_id = match[1]
    audit = command("get", original).stdout
    expected_audit = (f"ORDER id={original} kind=historic state=superseded revision=1\nROLLOVER successor={child_id} "
                      f"recipient={recipient} previous_pin={leaf_pin(bundle)} "
                      f"replacement_pin={leaf_pin(other_bundle)} reason={json.dumps(reason)}\n")
    if audit != expected_audit:
        raise RuntimeError(f"unexpected certificate rollover audit: {audit}")
    if command("run", original).stdout != audit:
        raise RuntimeError("running the retired order changed its result")
    rotated, packet = job(child_id)
    _, new_udp = gateway(other_pki)
    relay.sendto(packet, new_udp)
    accepted(rotated)
    # The shifted order already delivered this window with the same values.
    delivered(emt, [900, 1800], duplicate=True)
    if command(*action).stdout != command("get", child_id).stdout:
        raise RuntimeError("retry after completion changed the successor")
    print("Verified the linked rollover and ordered the original window with the replacement credentials.")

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
            old_job = read_desk(origin, "orders/" + original, assigned)
            assert (old_job["revision"], old_job["pin"], old_job["successor"]) == (1, leaf_pin(bundle), child_id)
            for path in ("gateways/" + recipient, "orders/" + original):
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
            pending = submit_order(origin, dispatcher, recipient, "listener-check", 2)["id"]
            try:
                urlopen(Request(origin + f"api/v1/orders/{pending}/dispatches", data=b'{"after":0}', headers=headers), timeout=5)
            except HTTPError as err:
                problem = json.load(err)
                assert err.code == 409 and err.headers["Content-Type"] == "application/problem+json"
                assert "listener unavailable" in problem["detail"] and err.headers["Location"] == f"/api/v1/orders/{pending}"
            else:
                raise AssertionError("dispatched without a bound listener")
            assert not read_desk(origin, "orders/" + pending, dispatcher)["attempts"]
            # REF-1 to REF-4 over REST: the reference identifies the order for this employee.
            reference = "order 2026-11-30/0173"
            first = submit_order(origin, dispatcher, recipient, reference, 2)
            assert first["client_reference"] == reference and first["state"] == "pending"
            assert submit_order(origin, dispatcher, recipient, reference, 2) == first
            submit_order(origin, dispatcher, recipient, reference, 2, window_start=900, status=422)
            # The same reference for another kind of order is another request.
            submit_order(origin, dispatcher, recipient, reference, 2, kind="on_demand", status=422)
            body = {"client_reference": reference, "recipient": recipient, "revision": 2,
                    "kind": "historic", "window_start": 0}
            api(origin, dispatcher, "v1/orders", body, 400)
            api(origin, dispatcher, "v1/orders", body, 400, {"Idempotency-Key": '"another"'})
            api(origin, dispatcher, "v1/orders", {**body, "client_reference": " padded"}, 400,
                {"Idempotency-Key": '" padded"'})
            api(origin, dispatcher, "v1/orders", {**body, "kind": "profile"}, 400,
                {"Idempotency-Key": json.dumps(reference)})
            with urlopen(origin + "api/v1/openapi.json", timeout=5) as document:
                assert json.load(document)["paths"]["/orders"]["post"]["operationId"] == "submitOrder"
            assert not select.select([relay], [], [], 0)[0]
        finally:
            desk.stop()

    snapshot = start_desk_and_read()
    assert start_desk_and_read() == snapshot
    print("Restarted the operator desk and recovered scoped gateway history, receipts and the original order.")

    # Bind the household so the following orders report its metering point (033).
    metering_point = f"DE00{int(prefix[:12], 16):029d}"[:33]
    unit = f"unit-{prefix[:8]}"
    bound = command("installation", "set", recipient, "--metering-point", metering_point, "--unit", unit,
                    "--control-path", "direct").stdout
    assert bound == (f'INSTALLATION metering_point="{metering_point}"\nUNIT id="{unit}"\n'
                     "CONTROL path=direct relay_contacts=false zero_feed_in_since=-\n"), bound

    # 043: the § 45 MsbG report over ten thousand locations, this gateway's among them.
    portfolio = work / "portfolio.json"
    portfolio.write_text(json.dumps({"locations": [
        {"metering_point": metering_point if i == 0 else f"DE{i:031d}", "due_since": "2027-02-01",
         "plant": {"watts": 9800, "commissioned": "2027-01-20"}} for i in range(10_000)]}))
    started = time.monotonic()
    standings = json.loads(command("quota", portfolio, "--json").stdout)
    assert time.monotonic() - started < 2, "the quota report is slow"
    [every_plant] = [s for s in standings if s["rule"] == "2d"]
    assert (every_plant["due"], every_plant["equipped"], every_plant["to_quota"]) == (10_000, 1, 8_999), every_plant

    def start_desk(*options):
        process = Service(stack, bins["gwad"], "ui", AUTO, *options)
        return process, process.until("UI operator ")

    def operations(process):
        return next(line for line in process.log if line.startswith("OPS ")
                    ).removeprefix("OPS ").removesuffix("metrics")

    def kill(process):
        process.process.kill()
        process.process.wait(timeout=3)
        process.reader.join()

    def authorize(key, name):
        job_id = submit_order(origin, key, recipient, name, 2)["id"]
        api(origin, key, f"v1/orders/{job_id}/dispatches", {"after": 0}, 202)
        return job_id

    def monitor(job_id, state, timeout=25):
        return until(lambda: api(origin, assigned, f"v1/orders/{job_id}/dispatches/1"),
                     lambda receipt: receipt["state"] == state, timeout)

    def timestamp(datagram):
        return int.from_bytes(datagram[12:20], "little", signed=True)

    # Crash with one reserved order and one receipt waiting on the same recipient.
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
    assert api(origin, assigned, f"v1/orders/{recovering}")["state"] == "pending"
    relay.sendto(new_packet, new_udp)
    assert monitor(recovering, "completed")["attempts"] == 2
    detail = api(origin, assigned, f"v1/orders/{recovering}")
    assert detail["state"] == "accepted" and "records" not in detail, detail
    delivered(emt, [0, 900, 1800])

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
    assert api(origin, assigned, f"v1/orders/{interrupted_id}")["state"] == "accepted"
    delivered(emt, [0, 900, 1800])
    print("Three process-kill boundaries preserved the reviewed receipt, original grant and one outcome.")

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
    delivered(emt, [0, 900, 1800])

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

    # 033: the desk delivers the orders' outcomes to a subscriber and acts on a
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
    completed = sink.wait(lambda e: e["type"] == "de.imsys.gateway.delivery.accepted"
                          and e["data"]["order"] == int(recovering))
    assert completed["type"] == "de.imsys.gateway.delivery.accepted"
    assert (completed["dataclassification"], completed["dataregulation"], completed["datacategory"]) == \
        ("confidential", "GDPR", "standard")
    assert completed["data"]["metering_point"] == completed["partitionkey"] == metering_point
    assert completed["subject"] == completed["data"]["client_reference"] == "crash-after-reservation"
    assert completed["data"]["kind"] == "historic" and "readings" not in completed["data"]
    # SR-011 (037): the event names the employee whose dispatch woke the gateway (CE-10).
    assert (completed["authtype"], completed["authid"]) == ("user", prefix + "-dispatch"), completed
    # SR-007, SR-008 (040): the pull feed gives a viewer its gateway's events in the same shape.
    feed = api(origin, assigned, "v1/events?limit=500")
    assert completed in feed["items"] and feed["next_cursor"] == feed["items"][-1]["id"]
    assert all(e["data"]["gateway"] == recipient for e in feed["items"]), feed
    state = [e for e in feed["items"] if e["type"] == "de.imsys.gateway.state.changed"]
    assert state[-1]["data"]["state"]["clock"]["synchronized"] and not state[-1]["data"]["active"]
    # 043: the erased household's limits left no event.
    assert not [e for e in feed["items"] if "limit." in e["type"] or "control-path." in e["type"]], feed
    follow = api(origin, assigned, "v1/events?cursor=" + feed["next_cursor"])
    assert follow == {"items": [], "next_cursor": feed["next_cursor"]}
    assert api(origin, unassigned, "v1/events")["items"] == []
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
    assert "metering_point" in command("get", recovering).stdout, "a refused erasure changed the order"
    assert post(events_url, sender_key, erasure) == (202, {"outcome": "anonymised"})
    assert post(events_url, sender_key, erasure) == (202, {"outcome": "duplicate"})
    assert "ERASED metering point removed" in command("get", recovering).stdout
    assert command("installation", "get", recipient).stdout == "INSTALLATION none\n"
    api(origin, assigned, "v1/events?cursor=" + feed["next_cursor"], status=410)
    # Orders placed before the gateway was bound to the household name only the gateway.
    left = api(origin, assigned, "v1/events?limit=500")["items"]
    assert all(e["type"].startswith("de.imsys.gateway.delivery.") and "metering_point" not in e["data"]
               for e in left), left
    assert "meters" not in api(origin, assigned, f"v1/gateways/{recipient}/state")["state"]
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
    ops = operations(desk)
    with urlopen(ops + "readyz", timeout=5) as ready:
        assert ready.status == 200
    with urlopen(ops + "metrics", timeout=5) as scrape:
        assert scrape.headers["Content-Type"].startswith("application/openmetrics-text")
        metrics = scrape.read().decode()
    assert "imsys_database_up 1" in metrics and 'imsys_events_undelivered{subscriber="meterstore"}' in metrics
    # Retired by now, so its certificate needs no attention.
    assert "imsys_gateways_certificate_expiring 0\n" in metrics, metrics
    for private in (recipient, metering_point, unit, prefix, "crash-after-reservation"):
        assert private not in metrics, f"{private} leaked into /metrics"
    listing = command("events", "list", "--limit", "1000").stdout
    assert f"id={confirmed['id']} " in listing and "pending=-" in listing, listing
    captured = work / "captured-events.json"
    captured.write_text(json.dumps(sink.seen))
    subprocess.run(["uv", "run", "--quiet", ROOT / "xtask/check-events.py", captured], check=True)
    desk.stop()
    print(f"Delivered {len(sink.seen)} signed events, refused a forged erasure and erased the household on a signed one.")

    # Twenty distinct recipients' orders share one callback owner. Withhold every
    # response so reaching four active exchanges and exceeding it are observable.
    serial = (int(prefix[:8], 16) % 5_000_000) * 20
    recipients = [f"0e54535402{serial + i:08x}" for i in range(20)]
    write_policy(work, [callback], [(r, "test", bundle) for r in recipients])
    commission(bins["gwad"], work, [upsert(r, f"Load {i}", "test", callback, wakeup)
               for i, r in enumerate(recipients)], prefix + "-load", "Dispatch capacity fixture")
    load_key = command("grant", prefix + "-load", "dispatcher", *recipients).stdout.strip()
    desk, origin = start_desk("--ops-listen", AUTO)
    # The lab's certificates last seven days.
    with urlopen(operations(desk) + "metrics", timeout=5) as scrape:
        assert "imsys_gateways_certificate_expiring 20\n" in scrape.read().decode()
    jobs = [submit_order(origin, load_key, r, f"load-{i}", 1)["id"] for i, r in enumerate(recipients)]
    for job_id in jobs:
        api(origin, load_key, f"v1/orders/{job_id}/dispatches", {"after": 0}, 202)
    for _ in range(4):
        relay.recvfrom(256)
    assert not select.select([relay], [], [], 1)[0], "exceeded four simultaneous exchanges"
    active = api(origin, load_key, "v1/orders?dispatch_state=running")["orders"]
    assert len(active) == len({j["recipient"] for j in active}) == 4
    assert len(api(origin, load_key, "v1/orders?dispatch_state=queued")["orders"]) == 16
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
