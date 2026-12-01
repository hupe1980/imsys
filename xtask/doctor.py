"""Say what this machine is missing to build, test and demo imsys, and how to fix it."""

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def run(*command):
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=20)
    except (OSError, subprocess.TimeoutExpired):
        return None
    return (done.stdout + done.stderr) if done.returncode == 0 else None


def version(text):
    match = re.search(r"(\d+)\.(\d+)(?:\.(\d+))?", text or "")
    return tuple(int(part or 0) for part in match.groups()) if match else None


def msrv():
    # The workspace's highest rust-version: gwad needs more than the libraries.
    metadata = json.loads(run("cargo", "metadata", "--no-deps", "--format-version", "1") or "{}")
    found = [version(p["rust_version"]) for p in metadata.get("packages", []) if p.get("rust_version")]
    return max(found, default=(1, 94, 0))


def at_least(found, wanted):
    return found is not None and found >= wanted


def text(numbers):
    return ".".join(map(str, numbers))


def main():
    rust = msrv()
    node = int((ROOT / "web/desk/.node-version").read_text().strip().lstrip("v").split(".")[0])
    curves = run("openssl", "ecparam", "-list_curves") or ""
    checks = [
        # name, ok, found, fix, required
        ("Rust", at_least(version(run("rustc", "--version")), rust), run("rustc", "--version"),
         f"rustup update stable (needs {text(rust)})", True),
        ("Python", sys.version_info >= (3, 11), sys.version.split()[0],
         "install Python 3.11 or later", True),
        ("uv", run("uv", "--version") is not None, run("uv", "--version"),
         "curl -LsSf https://astral.sh/uv/install.sh | sh", True),
        ("Node", at_least(version(run("node", "--version")), (node, 0, 0)), run("node", "--version"),
         f"install Node {node} (web/desk/.node-version)", True),
        ("npm", run("npm", "--version") is not None, run("npm", "--version"), "install npm with Node", True),
        ("OpenSSL Brainpool", "brainpoolP256r1" in curves, run("openssl", "version"),
         "install OpenSSL 3 with Brainpool curves (brew install openssl@3)", True),
        ("Docker", run("docker", "info", "--format", "{{.ServerVersion}}") is not None,
         run("docker", "--version"), "start Docker; it runs the PostgreSQL databases", True),
        ("just", shutil.which("just") is not None, run("just", "--version"), "cargo install just", True),
        ("zola", shutil.which("zola") is not None, run("zola", "--version"),
         "brew install zola (just site, just serve)", False),
        ("mosquitto", shutil.which("mosquitto") is not None, None,
         "brew install mosquitto (just eedi, just packages)", False),
        ("softhsm2", shutil.which("softhsm2-util") is not None, None,
         "brew install softhsm (just token)", False),
    ]
    missing = 0
    for name, ok, found, fix, required in checks:
        if ok:
            print(f"ok    {name:18} {(found or '').strip().splitlines()[0] if found else ''}")
        else:
            missing += required
            print(f"{'MISS' if required else 'opt'}  {name:18} {fix}")
    if missing:
        sys.exit(f"{missing} required tool(s) missing.")
    print("Ready: just demo")


if __name__ == "__main__":
    main()
