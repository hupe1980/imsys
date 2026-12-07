"""A lab OAuth issuer for platform accounts: RFC 8414 metadata, a JWKS and
client-credentials tokens in the RFC 9068 profile, over HTTPS with a private CA.

It stands in for the operator's identity provider (D-019). A client's secret is
`lab-secret-<client_id>`; the desk never sees it, only the signed token.
"""

import base64
import json
import subprocess
import time
import uuid
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import ssl
from threading import Thread
from urllib.parse import parse_qs, urlencode
from urllib.request import Request, urlopen


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def openssl(work, *args):
    return subprocess.run(["openssl", *args], cwd=work, check=True, capture_output=True).stdout


def secret(client_id):
    return "lab-secret-" + client_id


class Keys:
    def __init__(self, work):
        self.work = work
        openssl(work, "genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048", "-out", "signing.key")
        modulus = openssl(work, "rsa", "-in", "signing.key", "-noout", "-modulus").decode()
        n = bytes.fromhex(modulus.strip().split("=", 1)[1])
        self.jwks = {"keys": [{"kty": "RSA", "use": "sig", "alg": "RS256", "kid": "lab-1",
                               "n": b64(n), "e": "AQAB"}]}

    def sign(self, claims, header=None):
        header = header or {"alg": "RS256", "typ": "at+jwt", "kid": "lab-1"}
        payload = f"{b64(json.dumps(header).encode())}.{b64(json.dumps(claims).encode())}"
        signature = subprocess.run(["openssl", "dgst", "-sha256", "-sign", self.work / "signing.key"],
                                   input=payload.encode(), check=True, capture_output=True).stdout
        return f"{payload}.{b64(signature)}"


def tls(work):
    """A private CA and a 127.0.0.1 server certificate it issued."""
    openssl(work, "req", "-x509", "-newkey", "rsa:2048", "-noenc", "-days", "1",
            "-subj", "/CN=imsys lab issuer CA", "-keyout", "ca.key", "-out", "ca.pem",
            "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign",
            "-addext", "subjectKeyIdentifier=hash")
    openssl(work, "req", "-new", "-newkey", "rsa:2048", "-noenc", "-subj", "/CN=127.0.0.1",
            "-keyout", "https.key", "-out", "https.csr")
    (work / "leaf.ext").write_text("basicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\n"
                                   "subjectAltName=IP:127.0.0.1\nsubjectKeyIdentifier=hash\n"
                                   "authorityKeyIdentifier=keyid:always\n")
    openssl(work, "x509", "-req", "-in", "https.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-days", "1", "-extfile", "leaf.ext", "-out", "https.pem")


@contextmanager
def issuer(work):
    """Serve the issuer; yields its URL and writes `accounts.json` for GWAD_ACCOUNTS_CONFIG."""
    work = Path(work)
    work.mkdir(parents=True, exist_ok=True)
    tls(work)
    keys = Keys(work)
    state = {}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def answer(self, status, body):
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Cache-Control", "no-store")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self):
            url = state["url"]
            if self.path == "/.well-known/oauth-authorization-server":
                self.answer(200, {"issuer": url, "jwks_uri": url + "/jwks", "token_endpoint": url + "/token",
                                  "grant_types_supported": ["client_credentials"],
                                  "token_endpoint_auth_methods_supported": ["client_secret_basic"]})
            elif self.path == "/jwks":
                self.answer(200, keys.jwks)
            else:
                self.answer(404, {"error": "not_found"})

        def do_POST(self):
            if self.path != "/token":
                return self.answer(404, {"error": "not_found"})
            form = parse_qs(self.rfile.read(int(self.headers.get("Content-Length", 0))).decode())
            basic = self.headers.get("Authorization", "").removeprefix("Basic ")
            client, _, password = base64.b64decode(basic or "Og==").decode().partition(":")
            if form.get("grant_type") != ["client_credentials"] or not client or password != secret(client):
                return self.answer(401, {"error": "invalid_client"})
            # RFC 8707: the client names the resource; the token's audience is that resource.
            resource = form.get("resource", [""])[0]
            if not resource:
                return self.answer(400, {"error": "invalid_target"})
            now = int(time.time())
            token = keys.sign({"iss": state["url"], "sub": client, "client_id": client, "aud": resource,
                               "iat": now, "exp": now + 300, "jti": str(uuid.uuid4())})
            self.answer(200, {"access_token": token, "token_type": "Bearer", "expires_in": 300})

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(work / "https.pem", work / "https.key")
    server.socket = context.wrap_socket(server.socket, server_side=True)
    state["url"] = f"https://127.0.0.1:{server.server_port}"
    (work / "accounts.json").write_text(json.dumps({"issuers": [{"issuer": state["url"], "ca_file": "ca.pem"}]}))
    thread = Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield state["url"], keys
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


def token(url, ca, client, resource):
    """Client credentials (RFC 6749 §4.4) with a resource indicator (RFC 8707)."""
    credentials = base64.b64encode(f"{client}:{secret(client)}".encode()).decode()
    request = Request(url + "/token", method="POST",
                      data=urlencode({"grant_type": "client_credentials", "resource": resource}).encode(),
                      headers={"Authorization": "Basic " + credentials,
                               "Content-Type": "application/x-www-form-urlencoded"})
    with urlopen(request, context=ssl.create_default_context(cafile=ca), timeout=10) as response:
        return json.load(response)["access_token"]
