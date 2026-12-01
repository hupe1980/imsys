"""Start or remove the long-lived development PostgreSQL that `just test` and `just dev` use.

`up` prints the URL and keeps it in target/db-url, readable only by its owner.
`fresh NAME` recreates database NAME in it and prints that URL, so each run starts empty.
"""

import os
import secrets
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAME = "imsys-db"
URL_FILE = ROOT / "target/db-url"


def docker(*args, check=True, env=None):
    return subprocess.run(["docker", *args], capture_output=True, text=True, check=check,
                          env=env).stdout.strip()


def running():
    return docker("ps", "-q", "--filter", f"name=^{NAME}$") != ""


def wait(name, database):
    for _ in range(150):
        ready = subprocess.run(["docker", "exec", name, "pg_isready", "-q", "-h", "127.0.0.1",
                                "-d", database], check=False)
        if ready.returncode == 0:
            return
        time.sleep(0.2)
    sys.exit("PostgreSQL did not become ready")


def up():
    if running() and URL_FILE.is_file():
        print(URL_FILE.read_text().strip())
        return
    docker("rm", "-f", NAME, check=False)
    password = secrets.token_hex(24)
    # Loopback only, so nothing beyond this machine reaches it (SR-004).
    docker("run", "-d", "--name", NAME, "--label", "imsys.db=1", "-p", "127.0.0.1::5432",
           "-e", "POSTGRES_PASSWORD", "-e", "POSTGRES_DB=gwad", "postgres:18-alpine",
           env={**os.environ, "POSTGRES_PASSWORD": password})
    port = docker("port", NAME, "5432/tcp").splitlines()[0].rsplit(":", 1)[-1]
    wait(NAME, "gwad")
    url = f"postgres://postgres:{password}@127.0.0.1:{port}/gwad?sslmode=disable"
    URL_FILE.parent.mkdir(exist_ok=True)
    URL_FILE.unlink(missing_ok=True)
    descriptor = os.open(URL_FILE, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "w") as out:
        out.write(url + "\n")
    print(url)


def fresh(database):
    """Recreate DATABASE in the running container and return its URL."""
    if not (running() and URL_FILE.is_file()):
        up()
    docker("exec", NAME, "dropdb", "-U", "postgres", "--if-exists", "--force", database)
    docker("exec", NAME, "createdb", "-U", "postgres", database)
    return URL_FILE.read_text().strip().replace("/gwad?", f"/{database}?")


def down():
    docker("rm", "-f", NAME, check=False)
    URL_FILE.unlink(missing_ok=True)
    print(f"Removed {NAME}.")


if __name__ == "__main__":
    if sys.argv[1:2] == ["fresh"] and len(sys.argv) == 3 and sys.argv[2].isidentifier():
        print(fresh(sys.argv[2]))
    elif len(sys.argv) == 2 and sys.argv[1] in ("up", "down"):
        {"up": up, "down": down}[sys.argv[1]]()
    else:
        sys.exit("Usage: db.py up|down|fresh NAME")
