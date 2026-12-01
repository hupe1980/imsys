"""Run one CLS.EEDI example against a disposable, authenticated MQTT 5 broker."""

import argparse
import os
import pwd
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def private_file(path, data):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as handle:
        handle.write(data)


def check_permissions(directory, port, passwords):
    # Client profiles keep secrets out of argv and isolate the probes from user settings.
    for role, password in passwords.items():
        profile = directory / role
        profile.mkdir(mode=0o700)
        for tool in ("mosquitto_pub", "mosquitto_sub"):
            private_file(profile / tool, f"-u {role}\n-P {password}\n")

    def mqtt(tool, role, topic, *args):
        return subprocess.run(
            [tool, "-h", "127.0.0.1", "-p", str(port), "-V", "mqttv5",
             "-q", "1", "-t", topic, *args],
            env=dict(os.environ, XDG_CONFIG_HOME=str(directory / role), LC_ALL="C"),
            capture_output=True, text=True, timeout=5,
        )

    anonymous = mqtt("mosquitto_pub", "", "smgw/down", "-n")
    if anonymous.returncode != 135:  # MQTT 5 CONNACK Not authorized
        raise RuntimeError("broker did not reject anonymous access")

    for role, topic in [("device", "smgw/down"), ("backend", "smgw/up")]:
        result = mqtt("mosquitto_pub", role, topic, "-n")
        # Mosquitto 2.0 can exit zero after a negative PUBACK.
        if "publish 1 failed: not authorized" not in result.stderr.lower():
            raise RuntimeError(f"broker did not confirm a denied publish for {role}")

    topic = "smgw/down/acl-probe"
    mqtt("mosquitto_pub", "backend", topic, "-r", "-m", "fixture").check_returncode()
    allowed = mqtt("mosquitto_sub", "device", topic, "-C", "1", "-W", "2")
    if allowed.returncode or allowed.stdout.strip() != "fixture":
        raise RuntimeError("device could not read the broker permission probe")
    foreign = mqtt("mosquitto_sub", "backend", topic, "-C", "1", "-W", "1")
    # Mosquitto can grant the subscription and suppress delivery via the read ACL.
    if foreign.stdout or foreign.returncode not in (27, 135):
        raise RuntimeError("broker did not isolate device-bound messages from backend subscribers")
    mqtt("mosquitto_pub", "backend", topic, "-r", "-n").check_returncode()


def exercise(directory, command):
    with socket.socket() as candidate:
        candidate.bind(("127.0.0.1", 0))
        port = candidate.getsockname()[1]

    broker_dir = directory / "broker"
    broker_dir.mkdir(mode=0o700)
    passwords = {name: secrets.token_urlsafe(32) for name in ("backend", "device")}
    entries = "".join(f"{name}:{value}\n" for name, value in passwords.items())
    private_file(broker_dir / "passwords", entries)
    subprocess.run(["mosquitto_passwd", "-U", "passwords"], cwd=broker_dir, check=True, timeout=8)
    private_file(broker_dir / "acl", """user device
topic read smgw/down/#
topic write smgw/up/#
user backend
topic read smgw/up/#
topic write smgw/down/#
""")
    private_file(broker_dir / "broker.conf", f"""listener {port} 127.0.0.1
allow_anonymous false
password_file passwords
acl_file acl
persistence false
max_connections 8
max_packet_size 524288
max_queued_messages 64
log_dest stderr
""")
    identity = {}
    if os.geteuid() == 0:
        # Root-run CI containers use an unprivileged child. Only its working
        # directory and its hashed credentials are accessible after the drop.
        account = pwd.getpwnam("nobody")
        for path in (broker_dir, *broker_dir.iterdir()):
            os.chown(path, account.pw_uid, account.pw_gid)
        identity = dict(user=account.pw_uid, group=account.pw_gid, extra_groups=[])
    log = directory / "broker.log"
    with log.open("xb") as output:
        broker = subprocess.Popen(
            ["mosquitto", "-c", "broker.conf"], cwd=broker_dir,
            stdout=output, stderr=output, **identity,
        )
    try:
        # The kernel-selected port can be claimed before Mosquitto binds. Wait
        # for this child's own successful listener startup before sending secrets.
        deadline = time.monotonic() + 5
        while True:
            status = log.read_text(errors="replace")
            if broker.poll() is not None:
                hint = ("\nOn Ubuntu, AppArmor confines mosquitto to /etc/mosquitto: "
                        "sudo apparmor_parser -R /etc/apparmor.d/mosquitto"
                        if "Unable to open config file" in status else "")
                raise RuntimeError(f"Mosquitto failed to start:\n{status.strip()}{hint}")
            if any("mosquitto version " in line and line.endswith(" running")
                   for line in status.splitlines()):
                break
            if time.monotonic() >= deadline:
                raise RuntimeError("timed out waiting for Mosquitto to open its listener")
            time.sleep(0.025)

        check_permissions(directory, port, passwords)
        environment = dict(os.environ, SMGW_EEDI_PORT=str(port),
                           SMGW_EEDI_DEVICE_PASSWORD=passwords["device"],
                           SMGW_EEDI_BACKEND_PASSWORD=passwords["backend"])
        return subprocess.run(command, env=environment, timeout=900).returncode
    finally:
        broker.terminate()
        try:
            broker.wait(timeout=3)
        except subprocess.TimeoutExpired:
            broker.kill()
            broker.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__, usage="%(prog)s -- COMMAND [ARG ...]")
    parser.add_argument("command", nargs=argparse.REMAINDER)
    command = parser.parse_args().command
    if command[:1] == ["--"]:
        command = command[1:]
    if not command:
        parser.error("supply the example command after --")
    tools = ("mosquitto", "mosquitto_passwd", "mosquitto_pub", "mosquitto_sub")
    missing = [tool for tool in tools if not shutil.which(tool)]
    if missing:
        parser.error(f"missing {', '.join(missing)}; install Mosquitto 2 and its command-line clients")
    with tempfile.TemporaryDirectory(prefix="smgw-eedi-") as tmp:
        return exercise(Path(tmp), command)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda signum, _: sys.exit(128 + signum))
    try:
        sys.exit(main())
    except (OSError, subprocess.SubprocessError, RuntimeError) as error:
        sys.exit(str(error))
