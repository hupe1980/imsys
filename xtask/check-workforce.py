"""Exercise workforce sign-in over HTTPS through a private Dex identity provider."""

import argparse
import base64
import hashlib
import http.client
import json
import os
import secrets
import socket
import ssl
import subprocess
import tempfile
import time
from contextlib import ExitStack, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from urllib.parse import parse_qs, urlencode, urlsplit
from urllib.request import urlopen

from commissioning import commission, upsert, write_policy
from service_build import ROOT, build, build_desk

# Dex v2.46.1 multi-architecture manifest.
DEX = "ghcr.io/dexidp/dex@sha256:65b72ca0f4b0bf6d4ada84ec21da8851782563404ac7b8f926923d27ceced9ab"
NORTH = "0e5453540000000001"
SOUTH = "0e5453540000000002"


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def write_json(path, value):
    staged = path.with_suffix(".tmp")
    staged.write_text(json.dumps(value))
    staged.replace(path)


def certificates(work):
    def openssl(*args, data=None):
        return subprocess.run(
            ["openssl", *args],
            cwd=work,
            check=True,
            input=data,
            capture_output=True,
        ).stdout

    openssl(
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-noenc",
        "-days",
        "1",
        "-subj",
        "/CN=imsys workforce test CA",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign,cRLSign",
        "-addext",
        "subjectKeyIdentifier=hash",
    )
    (work / "idp").mkdir()
    public_keys = []
    for directory, san, host in ((".", "DNS:localhost", "localhost"), ("idp", "IP:127.0.0.1", "127.0.0.1")):
        stem = Path(directory) / "https"
        openssl(
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-noenc",
            "-subj",
            f"/CN={host}",
            "-keyout",
            str(stem.with_suffix(".key")),
            "-out",
            "leaf.csr",
        )
        (work / "leaf.ext").write_text(
            f"basicConstraints=critical,CA:FALSE\n"
            f"extendedKeyUsage=serverAuth\nsubjectAltName={san}\n"
            "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n"
        )
        cert = str(stem.with_suffix(".pem"))
        openssl(
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "1",
            "-extfile",
            "leaf.ext",
            "-out",
            cert,
        )
        pub = openssl("x509", "-in", cert, "-noout", "-pubkey")
        der = openssl("pkey", "-pubin", "-outform", "DER", data=pub)
        public_keys.append(base64.b64encode(hashlib.sha256(der).digest()).decode())
    return ",".join(public_keys)


def ready(issuer, ca):
    context = ssl.create_default_context(cafile=ca)
    for _ in range(100):
        try:
            with urlopen(issuer + "/.well-known/openid-configuration", context=context, timeout=2) as res:
                assert json.load(res)["issuer"] == issuer
                return
        except OSError:
            time.sleep(0.15)
    raise RuntimeError("Dex did not publish discovery over the trusted TLS connection")


@contextmanager
def desk_proxy(work):
    # This test proxy logs only the method, a fixed route category and the status.
    events = []
    upstream = {}

    class Proxy(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def forward(self):
            path = urlsplit(self.path).path
            allowed = path in ("/", "/desk.json", "/favicon.svg") or path.startswith(
                ("/assets/", "/auth/", "/api/")
            )
            if not allowed:
                self.send_error(404)
                return
            length = int(self.headers.get("Content-Length", 0))
            if length < 0 or length > 4096:
                self.send_error(413)
                return
            headers = {
                k: v
                for k, v in self.headers.items()
                if k.lower()
                in {"host", "cookie", "origin", "accept", "content-type", "authorization", "x-csrf-token", "idempotency-key"}
            }
            connection = http.client.HTTPConnection("127.0.0.1", upstream["port"], timeout=12)
            try:
                connection.request(self.command, self.path, self.rfile.read(length), headers)
                res = connection.getresponse()
                body = res.read()
                self.send_response(res.status)
                for name, value in res.getheaders():
                    if name.lower() not in (
                        "connection",
                        "transfer-encoding",
                        "content-length",
                        "date",
                        "server",
                    ):
                        self.send_header(name, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                events.append(
                    (
                        self.command,
                        path if path in ("/auth/login", "/auth/callback", "/auth/logout") else "desk",
                        res.status,
                    )
                )
            finally:
                connection.close()

        do_GET = do_POST = forward

    server = ThreadingHTTPServer(("127.0.0.1", 0), Proxy)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(work / "https.pem", work / "https.key")
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"https://localhost:{server.server_port}", upstream, events
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


def profiles():
    users = {}
    for role, label in (
        ("dispatcher", "North operator"),
        ("viewer", "South observer"),
        ("empty", "Unassigned employee"),
        ("denied", "Unbound employee"),
    ):
        uid = ("lab-" + role).encode()
        # Dex encodes the local user ID and connector name as an IDTokenSubject.
        subject = (
            base64.urlsafe_b64encode(bytes((10, len(uid))) + uid + b"\x12\x05local").rstrip(b"=").decode()
        )
        users[role] = {
            "id": "staff-" + role,
            "label": label,
            "email": role + "@example.test",
            "subject": subject,
            "userID": uid.decode(),
        }
    return users


def iam(action, role):
    # A configuration-backed test directory with a retryable post-disable event.
    lab = Path(os.environ["WORKFORCE_LAB_DIR"])
    dex = lab / "idp" / "dex.json"
    config = json.loads(dex.read_text())
    people = json.loads((lab / "directory.json").read_text())
    target = people[role]
    keep = [p for p in config["staticPasswords"] if p["userID"] != target["userID"]]
    if action == "enable":
        keep.append(target)
    if sorted(keep, key=lambda p: p["userID"]) != sorted(
        config["staticPasswords"], key=lambda p: p["userID"]
    ):
        config["staticPasswords"] = keep
        write_json(dex, config)
        subprocess.run(
            ["docker", "restart", "-t", "1", os.environ["WORKFORCE_DEX"]],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        ready(config["issuer"], lab / "ca.pem")
    if action == "disable":
        users = json.loads(os.environ["WORKFORCE_USERS"])
        subprocess.run(
            [os.environ["IMSYS_GWAD"], "workforce", "disable", config["issuer"], users[role]["subject"]],
            check=True,
        )


def probes(origin, work, local_credential):
    # Use separate HTTPS connections without automatic redirects or shared cookies.
    u = urlsplit(origin)

    def request(method, path, body=None, headers=None):
        conn = http.client.HTTPSConnection(
            u.hostname, u.port, context=ssl.create_default_context(cafile=work / "ca.pem")
        )
        try:
            conn.request(method, path, body, headers or {})
            res = conn.getresponse()
            return res.status, dict(res.getheaders()), res.read()
        finally:
            conn.close()

    assert request("GET", "/api/v1/session", headers={"Authorization": "Bearer " + local_credential})[0] == 401
    form = urlencode({"return_to": "#orders?state=pending"})
    headers = {"Origin": origin, "Content-Type": "application/x-www-form-urlencoded"}
    assert request("POST", "/auth/login", form, {**headers, "Origin": "https://elsewhere.example"})[0] == 403
    code, response, _ = request("POST", "/auth/login", form, headers)
    assert code == 303
    fields = {k.lower(): v for k, v in response.items()}
    assert fields["location"].startswith(os.environ["WORKFORCE_ISSUER"] + "/auth?")
    cookie = fields["set-cookie"]
    for flag in ("__Host-gwad-login=", "HttpOnly", "Secure", "SameSite=Lax", "Path=/"):
        assert flag in cookie
    assert "no-store" in fields["cache-control"] and fields["referrer-policy"] == "no-referrer"
    status, response, _ = request("GET", "/auth/callback?code=fixture-marker&state=unused")
    assert status == 303 and "sign-in-failed" in {k.lower(): v for k, v in response.items()}["location"]
    return request


def start_provider(stack, work, origin):
    public_port = port()
    issuer = f"https://127.0.0.1:{public_port}/dex"
    users = profiles()
    password = secrets.token_urlsafe(18)
    hashed = (
        subprocess.check_output(["htpasswd", "-niB", "-C", "10", "lab"], input=(password + "\n").encode())
        .decode()
        .strip()
        .split(":", 1)[1]
    )
    people = {
        role: {"email": user["email"], "userID": user["userID"], "username": user["id"], "hash": hashed}
        for role, user in users.items()
    }
    write_json(work / "directory.json", people)
    secret = secrets.token_urlsafe(32)
    (work / "client.secret").write_text(secret)
    idp = work / "idp"
    write_json(
        idp / "dex.json",
        {
            "issuer": issuer,
            "storage": {"type": "sqlite3", "config": {"file": "/lab/dex.db"}},
            "web": {"https": "0.0.0.0:5556", "tlsCert": "/lab/https.pem", "tlsKey": "/lab/https.key"},
            "oauth2": {"skipApprovalScreen": True, "responseTypes": ["code"]},
            "enablePasswordDB": True,
            "staticClients": [
                {
                    "id": "imsys-desk",
                    "secret": secret,
                    "name": "Gateway Administration",
                    "redirectURIs": [origin + "/auth/callback"],
                }
            ],
            "staticPasswords": list(people.values()),
        },
    )
    dex = subprocess.check_output(
        [
            "docker",
            "run",
            "--detach",
            "--rm",
            "--user",
            f"{os.getuid()}:{os.getgid()}",
            "-p",
            f"127.0.0.1:{public_port}:5556",
            "-v",
            f"{idp}:/lab",
            "--entrypoint",
            "dex",
            DEX,
            "serve",
            "/lab/dex.json",
        ],
        text=True,
    ).strip()
    stack.callback(subprocess.run, ["docker", "rm", "-f", dex], stdout=subprocess.DEVNULL, check=False)
    ready(issuer, work / "ca.pem")
    return issuer, users, password, secret, dex


def run():
    bins = build()
    from gwad_postgres import disposable_database

    with ExitStack() as stack:
        work = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="imsys-workforce-")))
        os.environ["GWAD_DATABASE_URL"] = stack.enter_context(disposable_database())
        spki = certificates(work)
        origin, upstream, events = stack.enter_context(desk_proxy(work))
        issuer, users, password, secret, dex = start_provider(stack, work, origin)
        config = work / "workforce.json"
        write_json(
            config,
            {
                "origin": origin,
                "issuer": issuer,
                "client_id": "imsys-desk",
                "client_secret_file": "client.secret",
                "ca_file": "ca.pem",
            },
        )
        os.environ.update(
            {
                "GWAD_AUTH_MODE": "workforce",
                "GWAD_WORKFORCE_CONFIG": str(config),
                "WORKFORCE_ISSUER": issuer,
                "WORKFORCE_DESK": origin,
                "WORKFORCE_PASSWORD": password,
                "WORKFORCE_USERS": json.dumps(users),
                "WORKFORCE_LAB_DIR": str(work),
                "WORKFORCE_SPKI": spki,
                "WORKFORCE_DEX": dex,
                "IMSYS_GWAD": bins["gwad"],
            }
        )
        gwad = bins["gwad"]
        subprocess.run([gwad, "init"], check=True)
        local = subprocess.check_output([gwad, "grant", "legacy", "viewer", "--all"], text=True).strip()
        pki = work / "pki"
        subprocess.run([bins["xtask"], "gen-pki", pki], check=True)
        callback = f"127.0.0.1:{port()}"
        wakeup = f"127.0.0.1:{port()}"
        # Sessions and scopes use the same commissioned inventory/dispatch path as the device lab.
        os.environ["GWAD_PROVISIONING"] = str(
            write_policy(work, [callback], [(r, "test", pki / "management/gwa") for r in (NORTH, SOUTH)])
        )
        commission(
            gwad,
            work,
            [
                upsert(r, name, "test", callback, wakeup)
                for r, name in ((NORTH, "North gateway"), (SOUTH, "South gateway"))
            ],
            "identity-lab",
            "Workforce lab",
        )
        for role, scope in (("dispatcher", NORTH), ("viewer", SOUTH), ("empty", "--none")):
            user = users[role]
            subprocess.run(
                [
                    gwad,
                    "workforce",
                    "grant",
                    issuer,
                    user["subject"],
                    user["id"],
                    user["label"],
                    "dispatcher" if role == "dispatcher" else "viewer",
                    scope,
                ],
                check=True,
            )
        desk_port = port()
        upstream["port"] = desk_port
        with (work / "desk.log").open("w") as log:
            proc = subprocess.Popen([gwad, "ui", f"127.0.0.1:{desk_port}", "--desk", str(build_desk())],
                                    stdout=log, stderr=log)

            def stop():
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=18)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait()

            stack.callback(stop)
            for _ in range(100):
                if proc.poll() is not None:
                    raise RuntimeError(
                        "Workforce desk failed startup: " + (work / "desk.log").read_text()[:500]
                    )
                if "UI operator " in (work / "desk.log").read_text():
                    break
                time.sleep(0.1)
            else:
                raise RuntimeError("Workforce desk did not become ready")
            request = probes(origin, work, local)
            subprocess.run(["node", ROOT / "xtask/check-workforce.cjs"], check=True)
            # The provider disappears after login starts. Exercise the back-channel timeout
            # with genuine locally issued state and its matching browser binding.
            _, reply, _ = request(
                "POST",
                "/auth/login",
                urlencode({"return_to": "#orders"}),
                {"Origin": origin, "Content-Type": "application/x-www-form-urlencoded"},
            )
            reply = {k.lower(): v for k, v in reply.items()}
            state = parse_qs(urlsplit(reply["location"]).query)["state"][0]
            binding = reply["set-cookie"].split(";", 1)[0]
            callback_path = "/auth/callback?" + urlencode({"code": "fixture-outage-code", "state": state})
            subprocess.run(["docker", "pause", dex], check=True, stdout=subprocess.DEVNULL)
            try:
                assert request("GET", "/api/v1/session")[0] == 401
                before = time.monotonic()
                status, reply, _ = request("GET", callback_path, headers={"Cookie": binding})
                assert (
                    status == 303 and "sign-in-failed" in {k.lower(): v for k, v in reply.items()}["location"]
                )
                assert time.monotonic() - before < 10
                subprocess.run(
                    [gwad, "workforce", "disable", issuer, users["dispatcher"]["subject"]], check=True
                )
            finally:
                subprocess.run(["docker", "unpause", dex], check=True, stdout=subprocess.DEVNULL)
            status, reply, _ = request("GET", callback_path, headers={"Cookie": binding})
            assert status == 303 and "sign-in-failed" in {k.lower(): v for k, v in reply.items()}["location"]
            output = (work / "desk.log").read_text()
            for value in [
                secret,
                password,
                local,
                binding,
                state,
                "fixture-marker",
                "fixture-outage-code",
                "?code=",
                "&state=",
            ]:
                assert value not in output and value not in str(events), "unexpected confidential log field"
            assert ("GET", "/auth/callback", 303) in events
            print(
                "HTTPS provider, local credential isolation, same-origin login and sanitized callback logs passed."
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--iam", nargs=2, metavar=("ACTION", "PROFILE"))
    args = parser.parse_args()
    if args.iam:
        action, role = args.iam
        if action not in {"disable", "enable"} or role not in profiles():
            parser.error("choose enable/disable and a fixture profile")
        iam(action, role)
    else:
        os.umask(0o077)
        run()
