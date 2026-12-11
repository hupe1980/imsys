# /// script
# requires-python = ">=3.11"
# dependencies = ["openapi-spec-validator>=0.7,<1"]
# ///
"""Check the desk's published OpenAPI document (034).

    uv run xtask/check-openapi.py

The document must validate as OpenAPI 3.1. Every operation needs an
`operationId`. Read operations declare `x-mcp {tool, level: read}`; writes,
the session, the event feed and the document itself declare none, so an agent platform cannot
expose them (conventions AUT-1, AUT-3). Every 4xx and 5xx answer is RFC 9457
problem details, and submitting a read takes `Idempotency-Key` (REF-3).
"""
import json
import sys
from pathlib import Path

from openapi_spec_validator import validate

ROOT = Path(__file__).resolve().parents[1]
PATH = ROOT / "schemas/api/v1/openapi.json"
UNEXPOSED = {"getSession", "getOpenApi", "listEvents"}

document = json.loads(PATH.read_text())
validate(document)
failures = []
components = document["components"]["responses"]
tools = set()
for path, item in document["paths"].items():
    for method, operation in item.items():
        name = operation.get("operationId")
        where = f"{method.upper()} {path}"
        if not name:
            failures.append(f"{where}: no operationId")
        mcp = operation.get("x-mcp")
        if method == "get" and name not in UNEXPOSED:
            if not mcp or mcp.get("level") != "read" or not mcp.get("tool"):
                failures.append(f"{where}: a read operation needs x-mcp {{tool, level: read}}")
            elif mcp["tool"] in tools:
                failures.append(f"{where}: tool {mcp['tool']} is declared twice")
            else:
                tools.add(mcp["tool"])
        elif mcp:
            failures.append(f"{where}: only read operations may be exposed to agents")
        for status, response in operation["responses"].items():
            if status[0] in "45":
                if "$ref" in response:
                    response = components[response["$ref"].rsplit("/", 1)[1]]
                if list(response.get("content", {})) != ["application/problem+json"]:
                    failures.append(f"{where} {status}: not problem details")
submit = document["paths"]["/orders"]["post"]
if {"$ref": "#/components/parameters/IdempotencyKey"} not in submit["parameters"]:
    failures.append("POST /orders: Idempotency-Key is missing")
for failure in failures:
    print(f"FAIL {failure}")
if failures:
    sys.exit(f"{len(failures)} OpenAPI contract failure(s)")
print(f"OpenAPI ok: {sum(len(i) for i in document['paths'].values())} operations, agent tools {sorted(tools)}")
