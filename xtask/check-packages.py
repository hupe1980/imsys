"""Build the release archives and exercise them together outside the checkout."""

import argparse
import hashlib
import json
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATES = ("mme", "smgw-core", "smgw-lmn", "smgw-cls", "smgw-sec", "smgw", "smgw-wan", "gwa-events",
          "gwa-service")


def cargo_metadata(directory, *args):
    output = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", *args], cwd=directory
    )
    return json.loads(output)


def lock_sources(directory):
    with (directory / "Cargo.lock").open("rb") as file:
        packages = tomllib.load(file)["package"]
    return {
        (p["name"], p["version"], p["source"], p.get("checksum"))
        for p in packages if "source" in p
    }


def extract_archives(workspace, checkout):
    versions = {
        p["name"]: p["version"] for p in checkout["packages"]
        if p["id"] in checkout["workspace_members"]
    }
    if len({versions[name] for name in CRATES}) != 1:
        raise ValueError("the release archives must share one version")
    archives = Path(checkout["target_directory"]) / "package"
    members = {name: f"{name}-{versions[name]}" for name in CRATES}
    release_sources = lock_sources(ROOT)
    for name, member in members.items():
        path = archives / f"{member}.crate"
        with path.open("rb") as file:
            digest = hashlib.file_digest(file, "sha256").hexdigest()
        release_sources.add((name, versions[name], "registry+https://github.com/rust-lang/crates.io-index", digest))
        with tarfile.open(path) as archive:
            archive.extractall(workspace, filter="data")

    # Check the lockfiles that ship to consumers, including the SHA-256 of
    # sibling archives, before applying local paths in the test workspace.
    for member in members.values():
        unexpected = lock_sources(workspace / member) - release_sources
        if unexpected:
            raise ValueError(f"{member} locks packages outside this release: {unexpected}")

    # Cargo replaces path dependencies with registry versions in release manifests.
    # Resolve those versions to this release's unpacked siblings.
    patches = [f'{name} = {{ path = "{member}" }}' for name, member in members.items()]
    manifest = [
        "[workspace]", 'resolver = "3"', f"members = {json.dumps(list(members.values()))}",
        "", "[patch.crates-io]", *patches, "",
    ]
    (workspace / "Cargo.toml").write_text("\n".join(manifest))
    shutil.copyfile(ROOT / "Cargo.lock", workspace / "Cargo.lock")
    return members


def check_resolution(workspace, members, host):
    # Cargo prunes the private services and xtask from the archive workspace lock.
    metadata = cargo_metadata(workspace, "--offline", "--all-features", "--filter-platform", host)
    unexpected = lock_sources(workspace) - lock_sources(ROOT)
    if unexpected:
        raise ValueError(f"archive dependencies differ from the release lock: {unexpected}")

    for package in metadata["packages"]:
        if package["name"] not in members:
            if package["source"] is None:
                raise ValueError(f"unexpected local package: {package['id']}")
            continue
        expected = workspace / members[package["name"]] / "Cargo.toml"
        if package["source"] is not None or Path(package["manifest_path"]) != expected:
            raise ValueError(f"{package['id']} did not resolve to {expected}")
        for dependency in package["dependencies"]:
            name = dependency["name"]
            # Siblings require this release as a caret minimum; exact pins would
            # block a patch release of one crate (umbrella hygiene, no `=` pins).
            if name in members and dependency["req"] != f"^{package['version']}":
                raise ValueError(f"{package['name']} must require {name} ^{package['version']}")
        if package["name"] in ("smgw-core", "mme") and package["dependencies"]:
            raise ValueError(f"{package['name']} must declare zero dependencies")

    for feature, expected in [
        (None, {"smgw", "smgw-core"}),
        ("lmn", {"smgw", "smgw-core", "smgw-lmn"}),
        ("cls", {"smgw", "smgw-core", "smgw-cls"}),
        ("wakeup-verify", {"smgw", "smgw-core", "smgw-sec"}),
    ]:
        command = ["cargo", "tree", "--offline", "--locked", "-p", "smgw", "--edges", "normal,build",
                   "--prefix", "none", "--format", "{p}"]
        if feature in ("cls", "lmn"):
            command.extend(["--depth", "1"])
        if feature:
            command.extend(["--features", feature])
        tree = subprocess.check_output(command, cwd=workspace, text=True)
        if {line.split()[0] for line in tree.splitlines()} != expected:
            raise ValueError(f"unexpected gateway dependencies for {feature or 'defaults'}:\n{tree}")


def exercise_archives(workspace):
    def cargo(command, package, *args):
        subprocess.run(["cargo", command, "--offline", "--locked", "-p", package, *args],
                       cwd=workspace, check=True)

    # Build the complete release together from the extracted, checksum-checked
    # siblings. Repeated local builds may reuse a version with different contents.
    subprocess.run(["cargo", "build", "--offline", "--locked", "--workspace", "--all-features",
                    "--all-targets"], cwd=workspace, check=True)
    pki = workspace / "test-pki"
    subprocess.run(["cargo", "run", "--locked", "-p", "xtask", "--", "gen-pki", pki],
                   cwd=ROOT, check=True)
    cargo("test", "mme")
    cargo("run", "gwa-events", "--features", "envelope", "--example", "envelope")
    cargo("run", "gwa-service", "--example", "hello")
    cargo("test", "gwa-service", "--all-features", "--all-targets")
    cargo("test", "smgw-wan", "--all-features", "--all-targets")
    cargo("test", "smgw-core", "--all-targets")
    cargo("test", "smgw-sec", "--features", "openssl", "--all-targets")
    cargo("test", "smgw-lmn", "--features", "simulator", "--all-targets")
    cargo("run", "smgw-lmn", "--features", "simulator", "--example", "dlms_backfill")
    cargo("run", "smgw-lmn", "--features", "simulator", "--example", "sml_backfill")
    cargo("test", "smgw-lmn", "--no-default-features", "--features", "mbus", "--all-targets")
    cargo("run", "smgw-lmn", "--features", "mbus", "--example", "oms_gas")
    cargo("test", "smgw-cls", "--features", "fnn-bridge", "--test", "lpc_bridge",
          "--test", "relay_bridge")
    cargo("test", "smgw-cls", "--features", "zaehlzeit", "--test", "zaehlzeit")
    cargo("run", "smgw-cls", "--features", "simulator,fsch-tariff", "--example",
          "mms_tariff", "--", pki)
    cargo("build", "smgw-cls", "--features", "eedi", "--example", "eedi_control")
    subprocess.run([sys.executable, ROOT / "xtask/run-eedi.py", "--", "cargo", "run",
                    "--offline", "--locked", "-p", "smgw-cls", "--features", "eedi", "--example",
                    "eedi_control", "--", pki], cwd=workspace, check=True)
    cargo("test", "smgw", "--features", "wakeup-store", "--lib")
    cargo("test", "smgw", "--features", "lmn", "--test", "composition")
    cargo("run", "smgw", "--features", "wakeup-store", "--example", "wakeup_verify",
          "--", "--replay-db", workspace / "replay.redb", "--fixture")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--allow-dirty", action="store_true",
                        help="include uncommitted changes in the release archives")
    args = parser.parse_args()
    # Cargo's transient registry may cache a sibling from an earlier build at
    # the same version. exercise_archives verifies these exact tarballs instead.
    command = ["cargo", "package", "--locked", "--all-features", "--no-verify"]
    for crate in CRATES:
        command.extend(["-p", crate])
    if args.allow_dirty:
        command.append("--allow-dirty")
    subprocess.run(command, cwd=ROOT, check=True)
    host = subprocess.check_output(["rustc", "--print", "host-tuple"], cwd=ROOT, text=True).strip()
    # Cache host dependencies, including dev-dependencies, before resolving the
    # extracted archives offline. This also locates Cargo's configured target directory.
    checkout = cargo_metadata(ROOT, "--locked", "--all-features", "--filter-platform", host)
    with tempfile.TemporaryDirectory() as directory:
        workspace = Path(directory).resolve()
        members = extract_archives(workspace, checkout)
        check_resolution(workspace, members, host)
        exercise_archives(workspace)
    print(f"Verified all {len(CRATES)} release archives.")


if __name__ == "__main__":
    main()
