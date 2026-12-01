"""A Standard Webhooks subscriber and sender for the event acceptance runs (033)."""
import base64
import hashlib
import hmac
import json
import os
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from queue import Empty, Queue
from threading import Thread
from urllib.error import HTTPError
from urllib.request import Request, urlopen


def new_key():
    return "whsec_" + base64.b64encode(os.urandom(32)).decode()


def signature(key, message_id, timestamp, body):
    secret = base64.b64decode(key.removeprefix("whsec_"))
    mac = hmac.new(secret, f"{message_id}.{timestamp}.".encode() + body, hashlib.sha256)
    return "v1," + base64.b64encode(mac.digest()).decode()


def post(url, key, event, timestamp=None):
    """Post a signed structured CloudEvent and return (status, JSON body)."""
    body = json.dumps(event).encode()
    timestamp = int(time.time()) if timestamp is None else timestamp
    request = Request(url, data=body, headers={
        "Content-Type": "application/cloudevents+json",
        "webhook-id": event["id"],
        "webhook-timestamp": str(timestamp),
        "webhook-signature": signature(key, event["id"], timestamp, body),
    })
    try:
        with urlopen(request, timeout=10) as response:
            return response.status, json.load(response)
    except HTTPError as error:
        with error:
            return error.code, json.loads(error.read() or b"{}")


class Subscriber:
    """Accept only correctly signed CloudEvents and keep them in arrival order."""

    def __init__(self, key):
        self.key = key
        self.received = Queue()
        self.seen = []
        outer = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                body = self.rfile.read(int(self.headers["Content-Length"]))
                expected = signature(outer.key, self.headers["webhook-id"],
                                     self.headers["webhook-timestamp"], body)
                if (self.headers["Content-Type"] != "application/cloudevents+json"
                        or expected not in self.headers["webhook-signature"].split(" ")):
                    self.send_response(401)
                    self.end_headers()
                    return
                event = json.loads(body)
                assert event["id"] == self.headers["webhook-id"]
                outer.received.put(event)
                self.send_response(204)
                self.end_headers()

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}/events"
        self.thread = Thread(target=self.server.serve_forever, daemon=True)

    def __enter__(self):
        self.thread.start()
        return self

    def __exit__(self, *_):
        self.server.shutdown()
        self.server.server_close()

    def wait(self, predicate, timeout=20):
        deadline = time.monotonic() + timeout
        for event in self.seen:
            if predicate(event):
                return event
        while time.monotonic() < deadline:
            try:
                event = self.received.get(timeout=max(0, deadline - time.monotonic()))
            except Empty:
                break
            self.seen.append(event)
            if predicate(event):
                return event
        raise AssertionError(f"no matching event among {[e['id'] for e in self.seen]}")
