"""Launch three local browser consoles on a disposable commissioned gateway route."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
from queue import Empty, Queue
import signal
import socket
import subprocess
import sys
import tempfile
from threading import Thread
from urllib.parse import urldefrag
import time

from commissioning import commission, upsert, write_policy
from dispatch_fixture import private_api as request, submit, until
from gwad_postgres import disposable_database
from service_build import build, build_desk

AUTO = "127.0.0.1:0"
RECIPIENT = "0e5453540000000001"


def launch(stack, command, prefixes):
    process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                               stderr=subprocess.STDOUT, text=True)
    def stop():
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    stack.callback(stop)
    ready = Queue()

    def drain():
        with process.stdout as stream:
            for line in stream:
                for prefix in prefixes:
                    if line.startswith(prefix):
                        ready.put((prefix, line[len(prefix):].strip()))
                        break
                else:
                    print(line.rstrip(), file=sys.stderr, flush=True)
        ready.put((None, None))

    Thread(target=drain, daemon=True).start()
    found = {}
    while len(found) < len(prefixes):
        try:
            key, value = ready.get(timeout=15)
        except Empty as exc:
            raise RuntimeError(f"{Path(command[0]).name} startup timed out") from exc
        if key is None:
            raise RuntimeError(f"{Path(command[0]).name} exited during startup")
        found[key] = value
    return process, [found[key] for key in prefixes]


def lab(command, bins, fleet, protocol):
    with tempfile.TemporaryDirectory(prefix="imsys-") as directory, ExitStack() as stack:
        work = Path(directory)
        pki = work / "pki"
        subprocess.run([bins["xtask"], "gen-pki", pki], check=True)
        subprocess.run([bins["gwad"], "init"], check=True)
        meter, (meter_address, meter_ui) = launch(stack, [bins["mme-sim"], "--listen", AUTO,
            "--protocol", protocol, "--state", work / "meter.sqlite", "--ui", AUTO],
            ["LISTEN ", "UI meter "])
        # Leave this port reserved until the simulator has both its own listeners.
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            callback = f"127.0.0.1:{sock.getsockname()[1]}"
            gateway, (udp, gateway_ui) = launch(stack, [bins["smgw-sim"], "serve",
                pki / "management/smgw", work / "replay.redb", AUTO, callback, meter_address,
                RECIPIENT, "--meter-protocol", protocol, "--ui", AUTO],
                ["READY smgw-sim udp=", "UI gateway "])
        routes = [upsert(RECIPIENT, "Demo gateway", "demo", callback, udp)]
        bindings = [(RECIPIENT, "demo", pki / "management/gwa")]
        devices = [meter, gateway]
        if fleet:
            second = work / "second-pki"
            subprocess.run([bins["xtask"], "gen-pki", second], check=True)
            # The workshop gateway reads its meter over the other LMN protocol.
            other = "dlms" if protocol == "sml" else "sml"
            other_meter, (other_address,) = launch(stack, [bins["mme-sim"], "--listen", AUTO,
                "--protocol", other, "--history", "gap", "--profile-delay-ms", "500"], ["LISTEN "])
            other_gateway, (other_udp,) = launch(stack, [bins["smgw-sim"], "serve", second / "management/smgw",
                work / "second.redb", AUTO, callback, other_address, "0e5453540000000002",
                "--meter-protocol", other], ["READY smgw-sim udp="])
            devices.extend([other_meter, other_gateway])
            other_recipient = "0e5453540000000002"
            routes.append(upsert(other_recipient, "Workshop gateway", "workshop", callback, other_udp))
            bindings.append((other_recipient, "workshop", second / "management/gwa"))
        os.environ["GWAD_PROVISIONING"] = str(write_policy(work, [callback], bindings))
        commission(bins["gwad"], work, routes, "initial", "Commission simulator fleet")
        operator, (operator_ui,) = launch(stack, [bins["gwad"], "ui", AUTO, "--desk", str(build_desk())],
                                     ["UI operator "])
        credential = subprocess.check_output([bins["gwad"], "grant", "demo-dispatcher", "dispatcher", "--all"], text=True).strip()
        operator_ui += "#access=" + credential
        # Advance the real simulated register and exercise the commissioned path.
        current = request(meter_ui, "meter")["readings"][-1]["utc"]
        for delta, count in [(50, 4), (82, 4), (67, 4), (136, 4)]:
            current = request(meter_ui, "meter/advance", {"expected":current, "delta":delta,
                                                          "count":count})["utc"]
        for first in (0, 1800):
            origin, fragment = urldefrag(operator_ui)
            read = submit(origin, fragment.removeprefix("access="), RECIPIENT, f"demo-{first}", 1, first)
            if first == 0:
                request(operator_ui, f"v1/reads/{read['id']}/dispatches", {"after": 0}, 202)
                result = until(lambda: request(operator_ui, f"v1/reads/{read['id']}"),
                               lambda job: job["state"] != "pending" or job["receipt"]["state"] == "stopped")
                if result["state"] != "succeeded":
                    raise RuntimeError("Demo read could not reach the meter")
        urls = {"MME_UI":meter_ui, "SMGW_UI":gateway_ui, "GWA_UI":operator_ui}
        if command:
            return subprocess.call(command, env={**os.environ, **urls, "IMSYS_LAB_DIR":directory, "IMSYS_XTASK":bins["xtask"], "IMSYS_GWAD":bins["gwad"]})
        for key, url in urls.items():
            print(f"{key:8} {url}", flush=True)
        print("Ctrl-C ends the session and removes the fixtures.", flush=True)
        while all(p.poll() is None for p in [*devices, operator]):
            time.sleep(.5)
        raise RuntimeError("A console service exited")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fleet", action="store_true", help="commission two gateways on one callback listener")
    parser.add_argument("--meter-protocol", choices=["dlms", "sml"], default="dlms",
                        help="LMN protocol between the demo meter and gateway (default dlms)")
    parser.add_argument("command", nargs=argparse.REMAINDER,
                        help="-- COMMAND runs a check with MME_UI, SMGW_UI and GWA_UI")
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    try:
        signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
        bins = build()
        with disposable_database() as url:
            os.environ["GWAD_DATABASE_URL"] = url
            sys.exit(lab(command, bins, args.fleet, args.meter_protocol))
    except KeyboardInterrupt:
        sys.exit(130)
