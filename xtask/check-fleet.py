"""Exercise a shared GWA listener and employee scopes under run-consoles.py --fleet."""
from concurrent.futures import ThreadPoolExecutor
from json import dumps, load, loads
import os
from pathlib import Path
import subprocess
from subprocess import check_output
import time
from urllib.error import HTTPError
from urllib.parse import urldefrag
from urllib.request import Request, urlopen

from commissioning import commission
from dispatch_fixture import api as call, private_api, submit as submit_order, until
from token_issuer import Keys, token as issue

origin, _ = urldefrag(os.environ["GWA_UI"])
north = "0e5453540000000001"
south = "0e5453540000000002"


def grant(employee, role, *scope):
    return check_output([os.environ["IMSYS_GWAD"], "grant", employee, role, *scope], text=True).strip()


def api(key, path, body=None, status=200):
    return call(origin, key, path, body, status)


def mcp(key, method, params=None, status=200, http="POST"):
    """One stateless MCP request; returns the JSON-RPC result, or the HTTP status."""
    headers = {"Content-Type": "application/json", "Accept": "application/json, text/event-stream",
               "MCP-Protocol-Version": "2025-11-25"}
    if key:
        headers["Authorization"] = "Bearer " + key
    body = {"jsonrpc": "2.0", "id": 1, "method": method, "params": params or {}}
    request = Request(origin + "mcp", headers=headers, method=http,
                      data=None if http == "GET" else dumps(body).encode())
    try:
        with urlopen(request, timeout=15) as response:
            assert status == 200, (method, response.status, status)
            answer = load(response)
    except HTTPError as error:
        with error:
            assert error.code == status, (method, error.code, status, error.read())
            return error.code
    assert "error" not in answer, answer
    return answer["result"]


def check_mcp(dispatcher, reader, job):
    """SR-001 to SR-006 (037): the read tools answer as REST does, for viewers only."""
    hello = {"protocolVersion": "2025-11-25", "capabilities": {},
             "clientInfo": {"name": "check-fleet", "version": "0"}}
    assert mcp(None, "initialize", hello, 401) == 401
    assert mcp(dispatcher, "initialize", hello, 403) == 403
    assert mcp(reader, "initialize", http="GET", status=405) == 405
    info = mcp(reader, "initialize", hello)
    assert info["serverInfo"]["name"] == "gwad" and "tools" in info["capabilities"]
    tools = mcp(reader, "tools/list")["tools"]
    assert sorted(t["name"] for t in tools) == [
        "get_dispatch", "get_gateway", "get_gateway_state", "get_order", "get_queues", "list_gateway_log",
        "list_gateways", "list_orders"]
    assert all(t["annotations"]["readOnlyHint"] and t["_meta"]["x-mcp"]["level"] == "read" for t in tools)
    def call(key, name, arguments):
        return mcp(key, "tools/call", {"name": name, "arguments": arguments})
    order = call(reader, "get_order", {"id": int(job)})
    assert not order.get("isError") and order["structuredContent"] == api(reader, f"v1/orders/{job}")
    page = call(reader, "list_gateways", {"status": "active"})
    assert page["structuredContent"] == api(reader, "v1/gateways?status=active")
    north_only = grant("north-agent", "viewer", north)
    outside = call(north_only, "get_gateway", {"recipient": south})
    assert outside["isError"] and "assignments" in outside["content"][0]["text"], outside
    assert call(north_only, "get_order", {"id": int(job), "invented": 1})["isError"]


def unauthorized(path, token=None, http="GET"):
    """The `WWW-Authenticate` challenge of a refused request."""
    headers = {"Authorization": "Bearer " + token} if token else {}
    request = Request(origin + path, headers=headers, method=http,
                      data=b"{}" if http == "POST" else None)
    try:
        urlopen(request, timeout=15).close()
    except HTTPError as error:
        with error:
            assert error.code == 401, (path, error.code, error.read())
            return error.headers["WWW-Authenticate"]
    raise AssertionError(f"{path} answered without a credential")


def check_accounts(dispatcher):
    """038: platforms reach the desk with their IdP's tokens (D-019), bound to an account."""
    gwad, issuer, ca = os.environ["IMSYS_GWAD"], os.environ["TOKEN_ISSUER"], os.environ["TOKEN_ISSUER_CA"]
    desk = origin.rstrip("/")
    def account(name, role, client, *scope):
        check_output([gwad, "account", "create", name, name.title(), role,
                      "--issuer", issuer, "--client", client, *scope])
    account("esales", "submitter", "esales-portal", north)
    account("ops-agent", "viewer", "ops-agent", "--all")
    account("north-agent-platform", "viewer", "north-agent", north)

    # SC-003: an MCP client starts from the 401 and finds the issuer by RFC 9728.
    challenge = unauthorized("mcp", http="POST")
    metadata_url = challenge.split('resource_metadata="')[1].split('"')[0]
    assert metadata_url == desk + "/.well-known/oauth-protected-resource/mcp", challenge
    with urlopen(metadata_url, timeout=10) as response:
        metadata = load(response)
    assert metadata["resource"] == desk + "/mcp" and metadata["authorization_servers"] == [issuer]
    agent = issue(issuer, ca, "ops-agent", metadata["resource"])
    tools = mcp(agent, "tools/list")["tools"]
    assert "get_gateway" in [t["name"] for t in tools]
    assert api(agent, "v1/session")["authtype"] == "service_account"
    # US2: an account sees exactly the gateways its binding names.
    scoped = issue(issuer, ca, "north-agent", metadata["resource"])
    outside = mcp(scoped, "tools/call", {"name": "get_gateway", "arguments": {"recipient": south}})
    assert outside["isError"], outside
    assert [g["recipient"] for g in api(scoped, "v1/gateways")["gateways"]] == [north]
    api(agent, "v1/orders", {}, 403)

    # SC-001: a submitter places an order in its scope and is named on it; it never decides.
    platform = issue(issuer, ca, "esales-portal", desk)
    session = api(platform, "v1/session")
    assert (session["employee_id"], session["authtype"], session["writable"]) == ("esales", "service_account", True)
    order = submit_order(origin, platform, north, "esales-2026-0001", 1)
    assert (order["created_by_id"], order["created_by"]) == ("esales", "Esales")
    assert submit_order(origin, platform, north, "esales-2026-0001", 1)["id"] == order["id"]
    submit_order(origin, platform, south, "esales-outside", 1, status=404)
    api(platform, f"v1/orders/{order['id']}/dispatches", {"after": 0}, 403)
    api(platform, f"v1/orders/{order['id']}/supersede", {"revision": 1, "reason": "renewal"}, 403)
    assert mcp(platform, "initialize", status=403) == 403
    api(dispatcher, f"v1/orders/{order['id']}/dispatches", {"after": 0}, 202)
    until(lambda: api(platform, f"v1/orders/{order['id']}"), lambda o: o["state"] == "accepted")

    # 043: a platform's limit is dispatched at once; the outcome is what the device did.
    def limit(reference, watts, status=201):
        return submit_order(origin, platform, north, reference, 1, status=status, limit={
            "direction": "consumption", "max_power_watts": watts, "duration_seconds": 900})
    def settled(order):
        return until(lambda: api(platform, f"v1/orders/{order['id']}"), lambda o: o["state"] != "pending")
    submit_order(origin, platform, south, "limit-outside", 1, status=404, limit={"direction": "consumption"})
    gateway = os.environ["SMGW_UI"]
    for answer, state, failure in [("confirms", "completed", None), ("refuses", "failed", "device_refused"),
                                   ("silent", "failed", "unanswered")]:
        private_api(gateway, "gateway/device", {"device": answer})
        started = time.monotonic()
        order = settled(limit("limit-" + answer, 4200))
        assert (order["state"], order.get("failure")) == (state, failure), order
        assert order["created_by_id"] == order["receipts"][0]["employee_id"] == "esales", order
        print(f"A platform's limit on a device that {answer}: {state} after {time.monotonic() - started:.1f} s.")
    outcomes = [(e["type"], e["data"]["client_reference"]) for e in api(platform, "v1/events?limit=500")["items"]
                if e.get("subject", "").startswith("limit-")]
    assert outcomes == [("de.imsys.gateway.limit.confirmed", "limit-confirms"),
                        ("de.imsys.gateway.limit.failed", "limit-refuses"),
                        ("de.imsys.gateway.limit.failed", "limit-silent")], outcomes
    # A repeat finds the settled order and sends nothing again.
    assert len(settled(limit("limit-silent", 4200))["receipts"]) == 1
    private_api(gateway, "gateway/device", {"device": "confirms"})

    # Tokens for another audience, from an unbound client or signed by another key: 401.
    assert "invalid_token" in unauthorized("api/v1/session", issue(issuer, ca, "esales-portal", "https://other.example"))
    assert "invalid_token" in unauthorized("api/v1/session", issue(issuer, ca, "unbound", desk))
    impostor = Path(os.environ["IMSYS_LAB_DIR"]) / "impostor"
    impostor.mkdir()
    forged = Keys(impostor).sign(
        {"iss": issuer, "aud": desk, "client_id": "esales-portal", "iat": int(time.time()), "exp": int(time.time()) + 60})
    assert "invalid_token" in unauthorized("api/v1/session", forged)

    # SC-002: revocation takes the very next request, whatever the token's lifetime.
    check_output([gwad, "account", "revoke", "esales"])
    assert "invalid_token" in unauthorized("api/v1/session", platform)
    listed = check_output([gwad, "account", "list"], text=True)
    assert "name=esales role=submitter gateways=0 state=revoked" in listed, listed
    assert api(dispatcher, f"v1/orders/{order['id']}")["created_by_id"] == "esales"
    print("Platform accounts: RFC 9728 discovery, scoped submission, no dispatch, forged and foreign tokens, revocation.")


def check_health(a, b, reader):
    """040: state, logs, alarms and the filters that find a gateway needing attention."""
    def read(key, recipient, kind, reference):
        order = submit_order(origin, key, recipient, reference, 1, kind=kind)["id"]
        api(key, f"v1/orders/{order}/dispatches", {"after": 0}, 202)
        return until(lambda: api(key, f"v1/orders/{order}"), lambda o: o["state"] != "pending")
    def needing(query):
        return [g["recipient"] for g in api(reader, "v1/gateways?" + query)["gateways"]]
    gateway = os.environ["SMGW_UI"]
    private_api(gateway, "gateway/clock", {"valid": False})
    assert read(a, north, "state", "health-state")["state"] == "completed"
    assert read(a, north, "system_log", "health-log")["window_start"] is None
    view = api(reader, f"v1/gateways/{north}/state")
    assert view["identification"] == "ETST0000000001" and not view["state"]["clock"]["synchronized"]
    [alarm] = [x for x in view["alarms"] if not x["acknowledged_at"]]
    assert alarm["source"] == "clock"
    log = api(reader, f"v1/gateways/{north}/log")["entries"]
    assert log[0]["code"] == "TST.4.0" and log[-1]["code"] == "TST.1.0", log
    assert needing("clock=unsynchronized") == needing("alarm=open") == [north, south]
    path = f"v1/alarms/{alarm['id']}/acknowledge"
    api(reader, path, {"note": "viewer"}, 403)
    api(b, path, {"note": "other gateway"}, 404)
    api(a, f"v1/gateways/{south}/state", status=404)
    api(a, f"v1/gateways/{south}/log", status=404)
    api(a, path, {"note": " "}, 400)
    api(a, path, {"note": "Time server restored"}, 204)
    private_api(gateway, "gateway/clock", {"valid": True})
    read(a, north, "state", "health-restored")
    # The workshop gateway keeps the wrong clock the demo gave it.
    assert needing("clock=unsynchronized") == [south]
    closed = next(x for x in api(a, f"v1/gateways/{north}/state")["alarms"] if x["id"] == alarm["id"])
    assert (closed["acknowledged_by"], closed["note"]) == ("north-dispatch", "Time server restored")
    for bad in ["clock=ok", "alarm=closed", "contact_before=yesterday"]:
        api(reader, "v1/gateways?" + bad, status=400)
    # SR-003: no kind reads the consumer log.
    api(a, "v1/orders?kind=user_log", status=400)
    print("Read state and log, raised and closed a clock alarm, and filtered the directory by health.")


def check_scale():
    """SC-002 (040): one filter finds the silent gateways of a 1,000-gateway fleet within a second."""
    work, gwad = Path(os.environ["IMSYS_LAB_DIR"]), os.environ["IMSYS_GWAD"]
    route = loads((work / "initial.manifest.json").read_text())[0]
    fleet = [{**route, "recipient": f"0e53434103{n:08x}", "name": f"Scale {n:04}"} for n in range(1000)]
    old = fleet[0]
    old["tr_edition"] = "1.1"
    policy = Path(os.environ["GWAD_PROVISIONING"])
    original = policy.read_text()
    rules = loads(original)
    bundle = next(b for b in rules["bundles"] if b["recipient"] == north)
    rules["bundles"] += [{**bundle, "recipient": g["recipient"]} for g in fleet]
    policy.write_text(dumps(rules))
    try:
        for n in (0, 500):
            commission(gwad, work, fleet[n:n + 500], f"scale-{n}", "Scale fixture")
    finally:
        policy.write_text(original)
    everyone = grant("scale-view", "viewer", "--all")
    start, found = time.monotonic(), 0
    since = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() - 86_400))
    page = api(everyone, f"v1/gateways?contact_before={since}")
    first_page = time.monotonic() - start
    while True:
        found += len(page["gateways"])
        if not page["next"]:
            break
        page = api(everyone, f"v1/gateways?contact_before={since}&after={page['next']}")
    assert found == 1000, found
    assert first_page < 1, first_page
    print(f"Found 1,000 silent gateways, the first page in {first_page * 1000:.0f} ms.")
    # 042 SC-001: the lab's certificates last seven days, so all of them end within 90.
    instant = lambda seconds: time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(time.time() + seconds))
    start = time.monotonic()
    page = api(everyone, f"v1/gateways?search=Scale&certificate_before={instant(90 * 86_400)}")
    took = time.monotonic() - start
    assert len(page["gateways"]) == 50 and page["next"] and took < 0.2, (len(page["gateways"]), took)
    assert page["gateways"][0]["tr_edition"] == "1.1" and page["gateways"][1]["tr_edition"] == "2.0"
    assert api(everyone, f"v1/gateways?certificate_before={instant(0)}")["gateways"] == []
    api(everyone, "v1/gateways?certificate_before=soon", status=400)
    # 042 SR-003: a gateway without the WAN-API takes no order, from the API or the command line.
    dispatcher = grant("scale-dispatch", "dispatcher", old["recipient"])
    submit_order(origin, dispatcher, old["recipient"], "old-edition", 1, kind="state", status=409)
    cli = subprocess.run([gwad, "submit", "old-edition", old["recipient"], "--state"],
                         capture_output=True, text=True)
    assert cli.returncode == 1 and "no WAN-API" in cli.stderr, cli
    assert api(dispatcher, "v1/orders")["orders"] == []
    print(f"Found expiring certificates in {took * 1000:.0f} ms and refused orders for a v1.1 gateway.")


def run():
    a, b = grant("north-dispatch","dispatcher",north), grant("south-dispatch","dispatcher",south)
    reader = grant("both-view","viewer",north,south)
    # The same request key is private to the employee who submitted it.
    def submit(key, recipient):
        return submit_order(origin, key, recipient, "shift-order", 1)["id"]
    first, second = submit(a, north), submit(b, south)
    assert first != second
    [gateway] = api(a, "v1/gateways")["gateways"]
    assert (gateway["recipient"], gateway["name"], gateway["revision"], gateway["active"]) == \
        (north, "Demo gateway", 1, True)
    assert {r["recipient"] for r in api(reader,"v1/gateways?status=active")["gateways"]} == {north,south}
    listed = api(a,"v1/orders")["orders"]
    assert all(j["recipient"] == north for j in listed)
    api(a, "v1/gateways/"+south,status=404)
    api(a, "v1/orders/"+second,status=404)
    api(a, "v1/orders/"+second+"/supersede", {"revision":1,"reason":"renewal"},404)
    submit_order(origin, a, south, "outside", 1, status=404)
    api(reader, "v1/orders/"+second+"/dispatches",{"after": 0},403)
    for invalid in [{}, {"after": -1}, {"after": True}, {"after": 1.5}, {"after": 2147483647}]:
        api(a, f"v1/orders/{first}/dispatches", invalid, 400)
    api(a, f"v1/orders/{first}/dispatches", {"after": 1}, 409)
    api(a, "v1/orders?dispatch_state=invalid", status=400)
    with ThreadPoolExecutor(2) as executor:
        actions = [executor.submit(api, key, f"v1/orders/{job}/dispatches", {"after": 0}, 202)
                   for key, job in [(a, first), (b, second)]]
        assert all(action.result()["number"] == 1 for action in actions)
    def completed(key, job):
        return until(lambda: api(key, f"v1/orders/{job}"), lambda j: j["state"] == "accepted")
    r1, r2 = completed(a, first), completed(b, second)
    replay = api(a, f"v1/orders/{first}/dispatches", {"after": 0})
    assert replay == api(reader, f"v1/orders/{first}/dispatches/1")
    assert replay["state"] == "completed" and replay["employee"] == "north-dispatch"
    api(b, f"v1/orders/{first}/dispatches/1", status=404)
    assert first in [row["id"] for row in api(a, "v1/orders?dispatch_state=completed")["orders"]]
    # The desk records the gateways' answers; the values went to the north EMT.
    assert "records" not in r1 and "records" not in r2
    # The demo already delivered this window; the EMT keeps it once and counts the repeat.
    deliveries = until(lambda: private_api(os.environ["EMT_UI"], "emt")["deliveries"],
                       lambda d: sum(1 + x["repeats"] for x in d) >= 2)
    assert [r["utc"] for r in deliveries[0]["records"]] == [0, 900, 1800]
    assert deliveries[0]["gateway"] == north
    assert r1["pin"] != r2["pin"]
    api(a, "v1/orders/"+second+"/dispatches",{"after": 0},404)
    for job, actor in [(first,"north-dispatch"),(second,"south-dispatch")]:
        detail=api(reader,"v1/orders/"+job)
        assert detail["created_by"] == actor
        assert [attempt["employee"] for attempt in detail["attempts"]] == [actor]
    check_mcp(a, reader, first)
    check_accounts(a)
    check_health(a, b, reader)
    # 043: a gateway that limits its device itself leaves the same evidence as a control box.
    paths = {}
    for key, recipient in [(a, north), (b, south)]:
        order = submit_order(origin, key, recipient, "both-paths", 1, limit={
            "direction": "consumption", "max_power_watts": 3000, "duration_seconds": 60})["id"]
        api(key, f"v1/orders/{order}/dispatches", {"after": 0}, 202)
        limit = until(lambda: api(key, f"v1/orders/{order}"), lambda o: o["state"] == "completed")["limit"]
        paths[limit["control_path"]] = {k for k, v in limit.items() if v is not None}
    assert set(paths) == {"box", "direct"} and paths["box"] == paths["direct"], paths
    check_scale()
    work = Path(os.environ["IMSYS_LAB_DIR"])
    gwad = os.environ["IMSYS_GWAD"]
    held = submit_order(origin, a, north, "before-retirement", 1)["id"]
    receipt = commission(gwad, work, [{"op": "retire", "recipient": north}], "retire-demo", "Meter removed")
    assert receipt["changes"][0]["pending"] >= 1
    assert not api(a, "v1/gateways/" + north)["active"]
    api(a, f"v1/orders/{held}/dispatches", {"after": 0}, 409)
    refused = subprocess.run([gwad, "run", held], text=True, capture_output=True)
    assert refused.returncode and "revision changed" in refused.stderr and "READY" not in refused.stdout
    assert api(a, "v1/orders/" + held)["attempts"] == []
    original = loads((work / "initial.manifest.json").read_text())
    restored = commission(gwad, work, [original[0]], "restore-demo", "Installation rechecked")
    assert len(restored["changes"]) == 1 and restored["changes"][0]["after"]["revision"] == 3
    replay = loads(check_output([gwad, "inventory", "apply", work / "retire-demo.review.json",
                                  "retire-demo", "--reason", "Meter removed"]))
    assert replay == receipt
    api(a, f"v1/orders/{held}/dispatches", {"after": 0}, 409)
    successor = api(a, f"v1/orders/{held}/supersede", {"revision":3,"reason":"Installation rechecked"})
    assert successor["revision"] == 3 and successor["predecessor"] == held
    api(a, f"v1/orders/{successor['id']}/dispatches", {"after": 0}, 202)
    completed(a, successor["id"])
    assert loads(check_output([gwad, "inventory", "receipt", "restore-demo"])) == restored
    # A paused gateway holds a real callback open while other employees use the desk.
    private_api(os.environ["SMGW_UI"], "gateway/reception", {"paused": True})
    stalled = [submit_order(origin, a, north, f"paused-{i}", 3)["id"] for i in range(20)]
    timings = []
    for job in stalled:
        start = time.monotonic()
        api(a, f"v1/orders/{job}/dispatches", {"after": 0}, 202)
        timings.append(time.monotonic() - start)
    assert max(timings) < 1, timings
    until(lambda: api(a, "v1/orders?dispatch_state=running"), lambda page: len(page["orders"]) == 1)
    active_start = time.monotonic()
    healthy = submit_order(origin, b, south, "ready", 1)["id"]
    api(b, f"v1/orders/{healthy}/dispatches", {"after": 0}, 202)
    completed(b, healthy)
    assert time.monotonic() - active_start < 10
    # Let the callback remain withheld for at least ten seconds.
    time.sleep(max(0, 10 - (time.monotonic() - active_start)))
    assert all(api(a, f"v1/orders/{job}")["state"] == "pending" for job in stalled)
    print(f"20 asynchronous admissions, slowest {max(timings)*1000:.0f} ms; second recipient completed.")
    rotated=grant("north-dispatch","viewer",south)
    api(a,"v1/session",status=401)
    api(rotated,"v1/orders/"+first,status=404)
    api(rotated,"v1/orders/"+second+"/dispatches",{"after": 0},403)
    check_output([os.environ["IMSYS_GWAD"],"revoke","north-dispatch"])
    api(rotated,"v1/gateways",status=401)
    # A new grant may authorize another receipt only after a fresh review.
    reviewer = grant("relief-dispatch", "dispatcher", north)
    exhausted_id = stalled[-1]
    stopped = until(lambda: api(reader, f"v1/orders/{exhausted_id}/dispatches/1"),
                    lambda receipt: receipt["state"] == "stopped")
    assert stopped["reason"] == "authority_changed" and stopped["attempts"] == 0
    path = f"v1/orders/{exhausted_id}/dispatches"
    assert api(reviewer, path, {"after": 0}) == stopped
    accepted = api(reviewer, path, {"after": 1}, 202)
    assert accepted["number"] == 2
    ended = until(lambda: api(reader, f"v1/orders/{exhausted_id}/dispatches/2"),
                  lambda receipt: receipt["state"] == "stopped", timeout=110)
    assert ended["reason"] == "attempts_exhausted" and ended["attempts"] == 3
    assert api(reader, f"v1/orders/{exhausted_id}")["state"] == "pending"
    private_api(os.environ["SMGW_UI"], "gateway/reception", {"paused": False})
    api(reviewer, path, {"after": 2}, 202)
    completed(reviewer, exhausted_id)
    assert api(reviewer, path, {"after": 1}) == ended
    print("Exhausted three reservations, then completed a separately reviewed receipt.")

    private_api(os.environ["SMGW_UI"], "gateway/reception", {"paused": True})
    def enqueue(index):
        job = submit_order(origin, reviewer, north, f"capacity-{index}", 3)["id"]
        api(reviewer, f"v1/orders/{job}/dispatches", {"after": 0}, 202)
        return job

    with ThreadPoolExecutor(8) as executor:
        capacity_jobs = list(executor.map(enqueue, range(1000)))
    overflow = submit_order(origin, reviewer, north, "overflow", 3)["id"]
    api(reviewer, f"v1/orders/{overflow}/dispatches", {"after": 0}, 429)
    assert api(reviewer, f"v1/orders/{overflow}")["receipt"] is None
    replay = api(reviewer, f"v1/orders/{capacity_jobs[0]}/dispatches", {"after": 0}, 202)
    assert replay["number"] == 1
    print("1,000 open receipts admitted; overflow returned Retry-After and original decisions replayed.")

    print("Concurrent pinned callbacks, scoped directory and queue, direct object denial, durable attribution, MCP reads, credential rotation and revocation passed.")


if __name__ == "__main__":
    run()
