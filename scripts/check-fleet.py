"""Exercise a shared GWA listener and employee scopes under run-consoles.py --fleet."""
from concurrent.futures import ThreadPoolExecutor
from json import loads
import os
from pathlib import Path
import subprocess
from subprocess import check_output
import time
from urllib.parse import urldefrag

from commissioning import commission
from dispatch_fixture import api as call, private_api, submit as submit_read, until

origin, _ = urldefrag(os.environ["GWA_UI"])
north = "0e5453540000000001"
south = "0e5453540000000002"


def grant(employee, role, *scope):
    return check_output([os.environ["IMSYS_GWAD"], "grant", employee, role, *scope], text=True).strip()


def api(key, path, body=None, status=200):
    return call(origin, key, path, body, status)


def run():
    a, b = grant("north-dispatch","dispatcher",north), grant("south-dispatch","dispatcher",south)
    reader = grant("both-view","viewer",north,south)
    # The same request key is private to the employee who submitted it.
    def submit(key, recipient):
        return submit_read(origin, key, recipient, "shift-read", 1)["id"]
    first, second = submit(a, north), submit(b, south)
    assert first != second
    assert api(a, "v1/gateways")["gateways"] == [{"recipient":north,"name":"Demo gateway","revision":1,"active":True}]
    assert {r["recipient"] for r in api(reader,"v1/gateways?status=active")["gateways"]} == {north,south}
    assert all(j["recipient"] == north for j in api(a,"v1/reads")["reads"])
    api(a, "v1/gateways/"+south,status=404)
    api(a, "v1/reads/"+second,status=404)
    api(a, "v1/reads/"+second+"/supersede", {"revision":1,"reason":"renewal"},404)
    submit_read(origin, a, south, "outside", 1, status=404)
    api(reader, "v1/reads/"+second+"/dispatches",{"after": 0},403)
    for invalid in [{}, {"after": -1}, {"after": True}, {"after": 1.5}, {"after": 2147483647}]:
        api(a, f"v1/reads/{first}/dispatches", invalid, 400)
    api(a, f"v1/reads/{first}/dispatches", {"after": 1}, 409)
    api(a, "v1/reads?dispatch_state=invalid", status=400)
    with ThreadPoolExecutor(2) as executor:
        actions = [executor.submit(api, key, f"v1/reads/{job}/dispatches", {"after": 0}, 202)
                   for key, job in [(a, first), (b, second)]]
        assert all(action.result()["number"] == 1 for action in actions)
    def completed(key, job):
        return until(lambda: api(key, f"v1/reads/{job}"), lambda j: j["state"] == "succeeded")
    r1, r2 = completed(a, first), completed(b, second)
    replay = api(a, f"v1/reads/{first}/dispatches", {"after": 0})
    assert replay == api(reader, f"v1/reads/{first}/dispatches/1")
    assert replay["state"] == "completed" and replay["employee"] == "north-dispatch"
    api(b, f"v1/reads/{first}/dispatches/1", status=404)
    assert first in [row["id"] for row in api(a, "v1/reads?dispatch_state=completed")["reads"]]
    assert [r["reference_utc"] for r in r1["records"]] == [0,900,1800]
    assert [r["reference_utc"] for r in r2["records"]] == [0,1800]
    assert r1["pin"] != r2["pin"]
    api(a, "v1/reads/"+second+"/dispatches",{"after": 0},404)
    for job, actor in [(first,"north-dispatch"),(second,"south-dispatch")]:
        detail=api(reader,"v1/reads/"+job)
        assert detail["created_by"] == actor
        assert [attempt["employee"] for attempt in detail["attempts"]] == [actor]
    work = Path(os.environ["IMSYS_LAB_DIR"])
    gwad = os.environ["IMSYS_GWAD"]
    read = submit_read(origin, a, north, "before-retirement", 1)["id"]
    receipt = commission(gwad, work, [{"op": "retire", "recipient": north}], "retire-demo", "Meter removed")
    assert receipt["changes"][0]["pending"] >= 1
    assert not api(a, "v1/gateways/" + north)["active"]
    api(a, f"v1/reads/{read}/dispatches", {"after": 0}, 409)
    refused = subprocess.run([gwad, "run", read], text=True, capture_output=True)
    assert refused.returncode and "revision changed" in refused.stderr and "READY" not in refused.stdout
    assert api(a, "v1/reads/" + read)["attempts"] == []
    original = loads((work / "initial.manifest.json").read_text())
    restored = commission(gwad, work, [original[0]], "restore-demo", "Installation rechecked")
    assert len(restored["changes"]) == 1 and restored["changes"][0]["after"]["revision"] == 3
    replay = loads(check_output([gwad, "inventory", "apply", work / "retire-demo.review.json",
                                  "retire-demo", "--reason", "Meter removed"]))
    assert replay == receipt
    api(a, f"v1/reads/{read}/dispatches", {"after": 0}, 409)
    successor = api(a, f"v1/reads/{read}/supersede", {"revision":3,"reason":"Installation rechecked"})
    assert successor["revision"] == 3 and successor["predecessor"] == read
    api(a, f"v1/reads/{successor['id']}/dispatches", {"after": 0}, 202)
    completed(a, successor["id"])
    assert loads(check_output([gwad, "inventory", "receipt", "restore-demo"])) == restored
    # A paused gateway holds a real callback open while other employees use the desk.
    private_api(os.environ["SMGW_UI"], "gateway/reception", {"paused": True})
    stalled = [submit_read(origin, a, north, f"paused-{i}", 3)["id"] for i in range(20)]
    timings = []
    for job in stalled:
        start = time.monotonic()
        api(a, f"v1/reads/{job}/dispatches", {"after": 0}, 202)
        timings.append(time.monotonic() - start)
    assert max(timings) < 1, timings
    until(lambda: api(a, "v1/reads?dispatch_state=running"), lambda page: len(page["reads"]) == 1)
    active_start = time.monotonic()
    healthy = submit_read(origin, b, south, "ready", 1)["id"]
    api(b, f"v1/reads/{healthy}/dispatches", {"after": 0}, 202)
    completed(b, healthy)
    assert time.monotonic() - active_start < 10
    # Let the callback remain withheld for at least ten seconds.
    time.sleep(max(0, 10 - (time.monotonic() - active_start)))
    assert all(api(a, f"v1/reads/{job}")["state"] == "pending" for job in stalled)
    print(f"20 asynchronous admissions, slowest {max(timings)*1000:.0f} ms; second recipient completed.")
    rotated=grant("north-dispatch","viewer",south)
    api(a,"v1/session",status=401)
    api(rotated,"v1/reads/"+first,status=404)
    api(rotated,"v1/reads/"+second+"/dispatches",{"after": 0},403)
    check_output([os.environ["IMSYS_GWAD"],"revoke","north-dispatch"])
    api(rotated,"v1/gateways",status=401)
    # A new grant may authorize another receipt only after a fresh review.
    reviewer = grant("relief-dispatch", "dispatcher", north)
    exhausted_id = stalled[-1]
    stopped = until(lambda: api(reader, f"v1/reads/{exhausted_id}/dispatches/1"),
                    lambda receipt: receipt["state"] == "stopped")
    assert stopped["reason"] == "authority_changed" and stopped["attempts"] == 0
    path = f"v1/reads/{exhausted_id}/dispatches"
    assert api(reviewer, path, {"after": 0}) == stopped
    accepted = api(reviewer, path, {"after": 1}, 202)
    assert accepted["number"] == 2
    ended = until(lambda: api(reader, f"v1/reads/{exhausted_id}/dispatches/2"),
                  lambda receipt: receipt["state"] == "stopped", timeout=110)
    assert ended["reason"] == "attempts_exhausted" and ended["attempts"] == 3
    assert api(reader, f"v1/reads/{exhausted_id}")["state"] == "pending"
    private_api(os.environ["SMGW_UI"], "gateway/reception", {"paused": False})
    api(reviewer, path, {"after": 2}, 202)
    completed(reviewer, exhausted_id)
    assert api(reviewer, path, {"after": 1}) == ended
    print("Exhausted three reservations, then completed a separately reviewed receipt.")

    private_api(os.environ["SMGW_UI"], "gateway/reception", {"paused": True})
    def enqueue(index):
        job = submit_read(origin, reviewer, north, f"capacity-{index}", 3)["id"]
        api(reviewer, f"v1/reads/{job}/dispatches", {"after": 0}, 202)
        return job

    with ThreadPoolExecutor(8) as executor:
        capacity_jobs = list(executor.map(enqueue, range(1000)))
    overflow = submit_read(origin, reviewer, north, "overflow", 3)["id"]
    api(reviewer, f"v1/reads/{overflow}/dispatches", {"after": 0}, 429)
    assert api(reviewer, f"v1/reads/{overflow}")["receipt"] is None
    replay = api(reviewer, f"v1/reads/{capacity_jobs[0]}/dispatches", {"after": 0}, 202)
    assert replay["number"] == 1
    print("1,000 open receipts admitted; overflow returned Retry-After and original decisions replayed.")

    print("Concurrent pinned callbacks, scoped directory and queue, direct object denial, durable attribution, credential rotation and revocation passed.")


if __name__ == "__main__":
    run()
