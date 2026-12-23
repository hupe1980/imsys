"""Follow the same dispatch receipt across fresh HTTP connections in the simulator lab."""

from json import dumps, load
import time
from urllib.error import HTTPError
from urllib.parse import urldefrag
from urllib.request import Request, urlopen


def api(origin, credential, path, body=None, status=200, headers=None):
    headers = {"Authorization": "Bearer " + credential, "Content-Type": "application/json", **(headers or {})}
    request = Request(origin + "api/" + path, headers=headers,
                      data=None if body is None else dumps(body).encode())
    try:
        response = urlopen(request, timeout=15)
    except HTTPError as error:
        with error:
            assert error.code == status, (path, error.code, status, error.read())
            if status == 429:
                assert error.headers["Retry-After"] == "5"
            return None
    with response:
        assert response.status == status, (path, response.status, status)
        if status == 204:
            return None
        data = load(response)
        if status == 202:
            assert response.headers["Location"] == data["monitor"]
        if status == 201:
            assert response.headers["Location"] == "/api/v1/orders/" + data["id"]
        return data


def submit(origin, credential, recipient, reference, revision, window_start=0, status=201,
           kind="historic", limit=None):
    """Submit an order over REST with its client reference in the body and in Idempotency-Key."""
    kind = "limit" if limit else kind
    body = {"client_reference": reference, "recipient": recipient, "revision": revision, "kind": kind}
    if kind in ("historic", "on_demand"):
        body["window_start"] = window_start
    if limit:
        body["limit"] = limit
    return api(origin, credential, "v1/orders", body, status,
               {"Idempotency-Key": dumps(reference)})


def private_api(url, path, body=None, status=200):
    origin, fragment = urldefrag(url)
    return api(origin, fragment.removeprefix("access="), path, body, status)


def until(read, predicate, timeout=25):
    deadline = time.monotonic() + timeout
    while True:
        result = read()
        if predicate(result):
            return result
        if time.monotonic() >= deadline:
            raise AssertionError(f"Timed out waiting for expected state: {result}")
        time.sleep(0.1)
