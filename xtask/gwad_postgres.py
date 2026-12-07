"""Run a command with a disposable, loopback-only PostgreSQL database for gwad."""

import os
from contextlib import contextmanager
import secrets
import subprocess
import time


@contextmanager
def disposable_database(label="imsys.test"):
    """Yield the URL of a fresh loopback PostgreSQL; LABEL lets `just demo-down` find a demo's."""
    with disposable_server(label) as (_, url):
        yield url


@contextmanager
def disposable_server(label="imsys.test"):
    """Yield the container and the URL of its `gwad` database."""
    password = secrets.token_hex(24)
    env = {**os.environ, "POSTGRES_PASSWORD": password}
    container = subprocess.check_output([
        "docker", "run", "--rm", "-d", "--label", f"{label}=1", "-p", "127.0.0.1::5432",
        "-e", "POSTGRES_PASSWORD", "-e", "POSTGRES_DB=gwad", "postgres:18-alpine",
    ], text=True, env=env).strip()
    try:
        port = subprocess.check_output(["docker", "port", container, "5432/tcp"],
                                       text=True).strip().split(":")[-1]
        for _ in range(100):
            ready = subprocess.run(["docker", "exec", container, "pg_isready", "-q",
                                    "-h", "127.0.0.1", "-d", "gwad"], check=False)
            if ready.returncode == 0:
                break
            time.sleep(0.2)
        else:
            raise RuntimeError("disposable PostgreSQL did not become ready")
        url = f"postgres://postgres:{password}@127.0.0.1:{port}/gwad?sslmode=disable"
        yield container, url
    finally:
        subprocess.run(["docker", "rm", "-f", container], stdout=subprocess.DEVNULL, check=True)
