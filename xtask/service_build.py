"""Build device roles independently so Cargo does not unify their DLMS features,
and build the GWA desk."""

import json
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[1]


def check_meter_role(name):
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "-p", name, "--edges", "normal,build",
         "--prefix", "none", "--format", "{p}|{f}"], text=True, cwd=ROOT)
    packages = {}
    for row in tree.splitlines():
        package, features = row.removesuffix(" (*)").split("|")
        packages[package.split()[0]] = set(features.split(","))
    expected, unwanted, foreign_crate = (
        ("server", "client", "smgw-core") if name == "mme-sim" else ("client", "server", "mme"))
    dlms = packages["dlms-cosem-kit"]
    # A simulator links neither the administrator nor its kit (SR-007 of 035).
    administrator = {"gwad", "gwa-service"} & packages.keys()
    if foreign_crate in packages or administrator or expected not in dlms or unwanted in dlms:
        raise RuntimeError(f"{name} has unexpected meter dependencies:\n{tree}")


def check_emt_role():
    """The EMT stand-in links neither the administrator nor a meter stack (P7)."""
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "-p", "emt-sim", "--edges", "normal,build",
         "--prefix", "none", "--format", "{p}"], text=True, cwd=ROOT)
    packages = {row.split()[0] for row in tree.splitlines()}
    foreign = {"gwad", "gwa-service", "smgw", "smgw-lmn", "dlms-cosem-kit", "mme"} & packages
    if foreign:
        raise RuntimeError(f"emt-sim links {sorted(foreign)}")


def build():
    executables = {}
    for name in ("mme-sim", "smgw-sim", "emt-sim", "gwad", "xtask"):
        # Cargo unifies features for packages built together. Exercise each service
        # with exactly the dependencies an operator gets when building it alone.
        if name in ("mme-sim", "smgw-sim"):
            check_meter_role(name)
        if name == "emt-sim":
            check_emt_role()
        command = ["cargo", "build", "--locked", "-p", name, "--bin", name,
                   "--message-format=json-render-diagnostics"]
        for line in subprocess.check_output(command, text=True, cwd=ROOT).splitlines():
            item = json.loads(line)
            if item["reason"] == "compiler-artifact" and item["executable"]:
                executables[name] = item["executable"]
        if name not in executables:
            raise RuntimeError(f"Cargo did not produce {name}")
    return executables


def build_desk():
    """Build web/desk/dist with the locked packages and return its path."""
    desk = ROOT / "web" / "desk"
    if not (desk / "node_modules").is_dir():
        subprocess.run(["npm", "ci", "--ignore-scripts"], cwd=desk, check=True)
    subprocess.run(["npm", "run", "build", "--", "--logLevel", "warn"], cwd=desk, check=True)
    return desk / "dist"
