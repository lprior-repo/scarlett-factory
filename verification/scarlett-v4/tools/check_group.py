"""Self-check for one endpoint classification file.

Usage: python3 ./http/check_group.py NN
Reads packets/group-NN.json and out/group-NN.yaml. Prints OK or a list of problems.
"""
import json
import re
import os
import subprocess
import sys
from pathlib import Path

import yaml

REPO = os.environ.get("SCARLETT_SOURCE_ARCHIVE")
BASE = Path(__file__).resolve().parent.parent / "http"
KINDS = {"read", "list", "create", "update", "delete", "action", "stream", "external_effect"}
SCOPES = {"public", "authenticated", "tenant", "project", "owner", "admin", "signature"}
IDEMP = {"safe", "idempotent", "request_id", "natural_key", "none"}
EFFECTS = {"none", "store_create", "store_update", "store_delete", "cascade_delete", "enqueue",
           "external_git", "external_provider", "external_http", "model_inference", "process_spawn",
           "file_write", "stream_open", "audit_write"}
AVAIL = {"always", "conditional_gitlab", "feature_flag", "config_required", "retired"}
STREAM = {"none", "sse", "websocket", "chunked"}
CONF = {"high", "medium", "low"}
REQUIRED = ["id", "method", "path", "kind", "resource", "parent", "mutates", "scope", "idempotency",
            "effects", "cascade", "availability", "stream", "errors", "preconditions", "postconditions",
            "handler", "confidence", "notes"]
SNAKE = re.compile(r"^[a-z][a-z0-9_]*$")


def main(nn):
    packets = json.load(open(f"{BASE}/packets/group-{nn}.json"))
    try:
        entries = yaml.safe_load(open(f"{BASE}/out/group-{nn}.yaml"))
    except FileNotFoundError:
        print(f"missing out/group-{nn}.yaml")
        return 1
    except yaml.YAMLError as exc:
        print(f"YAML does not parse: {exc}")
        return 1
    problems = []
    if not isinstance(entries, list):
        print("top level must be a YAML list")
        return 1
    want = {p["id"]: p for p in packets}
    seen = set()
    for i, e in enumerate(entries):
        where = f"entry {i} ({e.get('id') if isinstance(e, dict) else '?'})"
        if not isinstance(e, dict):
            problems.append(f"{where}: not a mapping")
            continue
        for k in REQUIRED:
            if k not in e:
                problems.append(f"{where}: missing field {k}")
        extra = set(e) - set(REQUIRED)
        if extra:
            problems.append(f"{where}: unknown fields {sorted(extra)}")
        pid = e.get("id")
        if pid not in want:
            problems.append(f"{where}: id not in packet")
            continue
        if pid in seen:
            problems.append(f"{where}: duplicate id")
        seen.add(pid)
        p = want[pid]
        if e.get("method") != p["method"] or e.get("path") != p["path"]:
            problems.append(f"{where}: method/path must equal the packet ({p['method']} {p['path']})")
        checks = [("kind", KINDS), ("scope", SCOPES), ("idempotency", IDEMP), ("availability", AVAIL),
                  ("stream", STREAM), ("confidence", CONF)]
        for field, allowed in checks:
            if e.get(field) not in allowed:
                problems.append(f"{where}: {field}={e.get(field)!r} not in {sorted(allowed)}")
        for field in ("resource", "parent"):
            if not isinstance(e.get(field), str) or not SNAKE.match(e[field]):
                problems.append(f"{where}: {field} must be snake_case")
        if not isinstance(e.get("mutates"), bool):
            problems.append(f"{where}: mutates must be true or false")
        eff = e.get("effects")
        if not isinstance(eff, list) or not eff or any(x not in EFFECTS for x in eff):
            problems.append(f"{where}: effects must be a non-empty list from {sorted(EFFECTS)}")
        elif ("none" in eff) != (eff == ["none"]):
            problems.append(f"{where}: effects 'none' must stand alone")
        if isinstance(eff, list) and isinstance(e.get("mutates"), bool):
            mutating = [x for x in eff if x not in ("none", "stream_open", "model_inference")]
            if e["mutates"] and not mutating:
                problems.append(f"{where}: mutates true but no mutating effect listed")
            if not e["mutates"] and mutating:
                problems.append(f"{where}: mutates false but effects {mutating} mutate")
        if e.get("kind") in ("read", "list") and e.get("mutates") is True:
            problems.append(f"{where}: a read or list must not mutate; use kind action if it does")
        if e.get("kind") in ("read", "list") and e.get("idempotency") != "safe":
            problems.append(f"{where}: read and list must use idempotency safe")
        if not isinstance(e.get("cascade"), list) or any(not isinstance(c, str) or not SNAKE.match(c) for c in e.get("cascade") or []):
            problems.append(f"{where}: cascade must be a list of snake_case resources")
        if e.get("kind") != "delete" and e.get("cascade"):
            problems.append(f"{where}: cascade only applies to kind delete")
        errs = e.get("errors")
        if not isinstance(errs, list) or any(not isinstance(x, int) or not 100 <= x <= 599 for x in errs):
            problems.append(f"{where}: errors must be a list of HTTP status integers")
        for field in ("preconditions", "postconditions"):
            v = e.get(field)
            if not isinstance(v, list) or any(not isinstance(x, str) or not x.strip() for x in v):
                problems.append(f"{where}: {field} must be a list of non-empty strings")
        if not isinstance(e.get("notes"), str):
            problems.append(f"{where}: notes must be a string (may be empty)")
        h = e.get("handler")
        if p.get("present_at_42db5275") == "no":
            if h not in ("", None) or e.get("availability") != "retired":
                problems.append(f"{where}: retired operation needs handler '' and availability retired")
            continue
        m = re.match(r"^([^:]+):(\d+)$", h or "")
        if not m:
            problems.append(f"{where}: handler must be path:line")
            continue
        if not REPO:
            problems.append(f"{where}: set SCARLETT_SOURCE_ARCHIVE to the preserved upstream git archive to verify handler locations")
            continue
        out = subprocess.run(["git", "-C", REPO, "show", f"HEAD:{m.group(1)}"], capture_output=True, text=True, check=False)
        if out.returncode != 0:
            problems.append(f"{where}: handler file {m.group(1)} not in repository")
        elif int(m.group(2)) > len(out.stdout.split("\n")):
            problems.append(f"{where}: handler line beyond end of file")
    missing = set(want) - seen
    if missing:
        problems.append(f"missing ids: {sorted(missing)}")
    if problems:
        print(f"{len(problems)} problem(s):")
        for x in problems:
            print(" -", x)
        return 1
    print(f"OK {len(entries)} entries")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
