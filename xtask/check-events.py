# /// script
# requires-python = ">=3.11"
# dependencies = ["jsonschema[format]>=4.23,<5"]
# ///
"""Check the published event schemas and examples (033).

    uv run xtask/check-events.py                 # schemas and published examples
    uv run xtask/check-events.py captured.json   # also a JSON array of received events

Every schema under schemas/events/v1 must be valid draft 2020-12,
closed (`additionalProperties: false` on every object), carry its own URL as
`$id`, and have no property that could carry a reading. Every example must be a complete CloudEvent with the stack's attributes,
and its `data` must validate against its `dataschema`; an extra or a missing
property must be refused. The erasure examples are checked against the
umbrella's `erasure@1` profile when ../open-utility-stack (or $OUS_CONTRACTS)
is checked out.
"""
import copy
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker

ROOT = Path(__file__).resolve().parents[1]
DIR = ROOT / "schemas/events/v1"
BASE = "https://hupe1980.github.io/imsys/contracts/events/v1/"
# The umbrella's contracts checkout; set OUS_CONTRACTS to point elsewhere.
UMBRELLA = Path(os.environ.get("OUS_CONTRACTS", ROOT.parent / "open-utility-stack/contracts")) / "check.py"
# The umbrella's check.py takes a `dataschema` URN as it stands.
ERASURE = {"urn:open-utility-stack:erasure:1", "urn:open-utility-stack:erasure:1:confirmation"}
INSTANT = re.compile(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z$")
failures = []


def fail(message):
    failures.append(message)
    print(f"FAIL {message}")


def closed(node, path="$"):
    if isinstance(node, dict):
        if node.get("type") == "object" and node.get("additionalProperties") is not False:
            fail(f"{path} is an open object")
        for key, value in node.items():
            closed(value, f"{path}.{key}")
    elif isinstance(node, list):
        for i, value in enumerate(node):
            closed(value, f"{path}[{i}]")


schemas = {}
for path in sorted(DIR.glob("*.json")):
    schema = json.loads(path.read_text())
    Draft202012Validator.check_schema(schema)
    if schema.get("$id") != BASE + path.name:
        fail(f"{path.name}: $id must be {BASE + path.name}")
    closed(schema, path.name)
    schemas[schema["$id"]] = Draft202012Validator(schema, format_checker=FormatChecker())


# The administrator never carries a reading (TR-03109-1 v2.0 §2.2.3, constitution P7).
VALUES = {"readings", "records", "value", "coefficient", "scale", "measured"}


def valueless(node, name, path="$"):
    if isinstance(node, dict):
        for key in VALUES & set(node.get("properties", {})):
            fail(f"{name}: {path}.{key} would carry a reading")
        for key, child in node.items():
            valueless(child, name, f"{path}.{key}")
    elif isinstance(node, list):
        for i, child in enumerate(node):
            valueless(child, name, f"{path}[{i}]")


for path in sorted(DIR.glob("*.json")):
    valueless(json.loads(path.read_text()), path.name)


def check(event, name, example):
    for key in ["specversion", "id", "source", "type", "dataschema", "time", "partitionkey", "dataclassification", "data"]:
        if key not in event:
            fail(f"{name}: missing {key}")
    if event.get("specversion") != "1.0" or not str(event.get("type", "")).startswith("de.imsys."):
        fail(f"{name}: not a CloudEvents 1.0 imsys event")
    if len(event.get("id", "")) > 256 or not INSTANT.match(event.get("time", "")):
        fail(f"{name}: id or time out of profile")
    if event.get("dataclassification") not in {"public", "internal", "confidential", "restricted"}:
        fail(f"{name}: unknown dataclassification")
    if "dataregulation" in event and event.get("datacategory") not in {"standard", "sensitive", "special-category"}:
        fail(f"{name}: dataregulation without a known datacategory")
    if example and f"{event.get('type')}.json" != name:
        fail(f"{name}: file name must be the event type")
    dataschema = event.get("dataschema")
    if dataschema in schemas:
        if dataschema != BASE + event["type"] + ".json":
            fail(f"{name}: dataschema must name the type's own schema")
        validator = schemas[dataschema]
        errors = [e.message for e in validator.iter_errors(event["data"])]
        if errors:
            fail(f"{name}: {errors[0]}")
        extra = copy.deepcopy(event["data"])
        extra["unexpected"] = True
        if validator.is_valid(extra):
            fail(f"{name}: an extra property was accepted")
        for key in validator.schema["required"]:
            missing = copy.deepcopy(event["data"])
            missing.pop(key)
            if validator.is_valid(missing):
                fail(f"{name}: missing {key} was accepted")
        print(f"ok   {name}")
    elif dataschema in ERASURE:
        if not UMBRELLA.exists():
            print(f"skip {name}: {UMBRELLA} not found")
            return
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as data:
            json.dump(event["data"], data)
        result = subprocess.run(
            ["uv", "run", "--quiet", str(UMBRELLA), dataschema, data.name],
            capture_output=True,
            text=True,
        )
        Path(data.name).unlink()
        if result.returncode != 0:
            fail(f"{name}: {dataschema}: {result.stdout.strip() or result.stderr.strip()}")
        else:
            print(f"ok   {name} ({dataschema})")
    else:
        fail(f"{name}: dataschema {dataschema} is not published here or by the umbrella")



for path in sorted((DIR / "examples").glob("*.json")):
    check(json.loads(path.read_text()), path.name, True)
for argument in sys.argv[1:]:
    for i, event in enumerate(json.loads(Path(argument).read_text())):
        check(event, f"{Path(argument).name}[{i}] {event.get('id')}", False)

if failures:
    sys.exit(f"{len(failures)} event contract failure(s)")
print("event contracts ok")
