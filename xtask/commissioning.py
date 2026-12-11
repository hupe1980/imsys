"""Provision synthetic GWA trust independently of the route manifest, then review and apply it."""

import csv
import json
from pathlib import Path
import subprocess


def leaf_pin(bundle):
    # The issuer's inventory supplies the expected device identity independently of the GWA bundle.
    with (bundle.parents[1] / "manifest.tsv").open(newline="") as source:
        pins = [row["sha256"] for row in csv.DictReader(source, delimiter="\t")
                if row["leg"] == "management" and row["role"] == "smgw"]
    if len(pins) != 1:
        raise ValueError("fixture issuer manifest needs exactly one management SMGW certificate")
    return pins[0]


def write_policy(work: Path, listeners, bindings, events=None):
    bundles = [
        {"recipient": recipient, "handle": handle, "path": str(bundle.relative_to(work)),
         "pin": leaf_pin(bundle)} for recipient, handle, bundle in bindings
    ]
    file = work / "provisioning.json"
    staged = file.with_suffix(".new")
    policy = {"listeners": sorted(set(listeners)), "bundles": bundles}
    if events is not None:
        policy["events"] = events
    staged.write_text(json.dumps(policy))
    staged.replace(file)
    return file


def upsert(recipient, name, handle, callback, wakeup, edition="2.0"):
    return {"op": "upsert", "recipient": recipient, "name": name, "tr_edition": edition, "bundle": handle,
            "callback": callback, "wakeup": wakeup}


def commission(gwad, work, entries, request_id, reason):
    manifest = work / f"{request_id}.manifest.json"
    manifest.write_text(json.dumps(entries))
    review = work / f"{request_id}.review.json"
    with review.open("w") as out:
        subprocess.run([gwad, "inventory", "preview", manifest], stdout=out, check=True)
    return json.loads(subprocess.check_output(
        [gwad, "inventory", "apply", review, request_id, "--reason", reason]))
