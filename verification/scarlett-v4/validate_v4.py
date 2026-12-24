"""Validate the v4 layer against the v3 contract and the implementation baseline.

Usage: python3 validate_v4.py <bundle_dir> <repo_dir> --http-control-evidence <fresh_external_dir>

Checks
  1. Implementation-status.yaml matches its JSON Schema and has no duplicate keys.
  2. Requirement, case, and milestone keys match the supplied v4 catalog.
  3. Summary counts match their entries; cited test symbols and baseline references resolve, without judging behavioral coverage.
  4. HTTP coverage rows and the 563 cleaned operation contracts agree with the OpenAPI model; 562 live operations are represented in OpenAPI.
  5. Historical lifecycle and HTTP contract/as-built results match their result rows; current HTTP controls require a complete fresh external run bound to the exact model, inputs, commands, configs, logs, receipts, and expected failures.
  6. SHA256SUMS is a complete bundle-relative integrity manifest; it does not establish provenance or authenticity.
  7. ScarlettFactory.md contains every operation and both shipped TLA+ sources verbatim.
Exit status 0 only when every check passes.
"""
import argparse
import collections
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import time

import jsonschema
import yaml

parser = argparse.ArgumentParser(description="Validate the Scarlett v4 verification bundle")
parser.add_argument("bundle_dir")
parser.add_argument("repo_dir")
parser.add_argument("--http-control-evidence", required=True,
                    help="fresh output root created by http/run_controls.py, outside the bundle")
args = parser.parse_args()
bundle, repo = os.path.realpath(args.bundle_dir), args.repo_dir
http_control_evidence = os.path.realpath(args.http_control_evidence)
failures = []


def fail(msg):
    failures.append(msg)


if not os.path.isdir(bundle):
    fail(f"bundle: directory does not exist: {bundle}")
if not os.path.isdir(http_control_evidence):
    fail(f"HTTP controls: evidence root does not exist: {http_control_evidence}")
if Path(args.http_control_evidence).is_symlink():
    fail("HTTP controls: evidence root is a symlink")


class UniqueKeyLoader(yaml.SafeLoader):
    pass


def _no_duplicates(loader, node, deep=False):
    keys = [loader.construct_object(k, deep=deep) for k, _ in node.value]
    dup = [k for k, n in collections.Counter(keys).items() if n > 1]
    if dup:
        raise yaml.constructor.ConstructorError(None, None, f"duplicate keys {dup}", node.start_mark)
    return loader.construct_mapping(node, deep)


UniqueKeyLoader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, _no_duplicates)


def load_yaml_unique(path):
    with open(path, encoding="utf-8") as fh:
        return yaml.load(fh, Loader=UniqueKeyLoader)


def load(name):
    with open(f"{bundle}/{name}") as fh:
        return yaml.load(fh, Loader=UniqueKeyLoader)


status = load("Implementation-status.yaml")
schema = load("Implementation-status.schema.yaml")
catalog = load("Requirements.yaml")
full_catalog = load("Scarlett-Factory-Spec.yaml")
commit = status["implementation_baseline"]

# 1. Schema
for err in jsonschema.Draft202012Validator(schema).iter_errors(status):
    fail(f"schema: {'/'.join(map(str, err.path))}: {err.message}")

# 2. Keys match the supplied v4 catalog
for key in ("requirements", "acceptance_cases", "milestones"):
    if set(status[key]) != set(catalog[key]):
        fail(f"{key}: keys differ from Requirements.yaml: {sorted(set(status[key]) ^ set(catalog[key]))}")

# 3. Summary counts
m = collections.Counter(v["status"] for v in status["milestones"].values())
a = collections.Counter(v["coverage"] for v in status["acceptance_cases"].values())
for k, v in status["summary"]["milestones"].items():
    if m.get(k, 0) != v:
        fail(f"summary.milestones.{k}={v} but entries give {m.get(k, 0)}")
for k, v in status["summary"]["acceptance_cases"].items():
    if a.get(k, 0) != v:
        fail(f"summary.acceptance_cases.{k}={v} but entries give {a.get(k, 0)}")


# 3b. Free-text items are whole sentences (catches YAML flow lists split on commas)
for mid, mval in status["milestones"].items():
    for item in mval["remaining"]:
        if not (item[:1].isupper() and item.rstrip().endswith((".", ")"))):
            fail(f"milestones.{mid}.remaining: not a full sentence: {item!r}")

# 4-6. Citations at the baseline commit
def git(*args):
    return subprocess.run(["git", "-C", repo, *args], capture_output=True, text=True)


_cache = {}
baseline_api_dir = "crates/scarlett-server/src/api"
normalized_api_prefix = f"{baseline_api_dir}/factory-legacy-api-"
_baseline_api_paths = None


def file_lines(path):
    global _baseline_api_paths
    if path not in _cache:
        out = git("show", f"{commit}:{path}")
        if (out.returncode and commit == "42db5275b5b7662dad856f82d5b56b9e70ce7832"
                and path.startswith(normalized_api_prefix)):
            if _baseline_api_paths is None:
                tree = git("ls-tree", "-r", "--name-only", commit, "--", baseline_api_dir)
                _baseline_api_paths = tree.stdout.splitlines() if tree.returncode == 0 else []
            suffix = re.escape(path.removeprefix(normalized_api_prefix))
            pattern = re.compile(rf"{re.escape(baseline_api_dir)}/factory-[a-z0-9]+-api-{suffix}")
            candidates = [name for name in _baseline_api_paths if pattern.fullmatch(name)]
            if len(candidates) == 1:
                out = git("show", f"{commit}:{candidates[0]}")
        _cache[path] = out.stdout.splitlines() if out.returncode == 0 else None
    return _cache[path]


def check_path_ref(ref, where):
    m = re.match(r"^([^:]+?)(?::(\d+)(?:-(\d+))?)?$", ref)
    if not m:
        fail(f"{where}: unparsable ref {ref!r}")
        return
    path, lo, hi = m.group(1), m.group(2), m.group(3)
    lines = file_lines(path)
    if lines is None:
        if git("cat-file", "-e", f"{commit}:{path}").returncode != 0:
            fail(f"{where}: {path} does not exist at {commit[:8]}")
        return
    end = int(hi or lo or 0)
    if end and end > len(lines):
        fail(f"{where}: {ref} beyond end of file ({len(lines)} lines)")


def check_test(t, where):
    lines = file_lines(t["file"])
    if lines is None:
        fail(f"{where}: test file {t['file']} missing")
        return
    pat = re.compile(rf"\bfn\s+{re.escape(t['name'])}\s*[<(]")
    if not any(pat.search(line) for line in lines):
        fail(f"{where}: fn {t['name']} not found in {t['file']}")


def check_evidence(e, where):
    if e["kind"] == "test":
        check_test(e, where)
    elif e["kind"] == "code":
        if e["ref"] != "none":
            check_path_ref(e["ref"], where)
    elif e["kind"] == "commit":
        if git("cat-file", "-e", f"{e['ref']}^{{commit}}").returncode != 0:
            fail(f"{where}: commit {e['ref']} not found")


cited_tests = 0
for mid, mval in status["milestones"].items():
    for e in mval["evidence"]:
        check_evidence(e, f"milestones.{mid}")
for cid, cval in status["acceptance_cases"].items():
    seen_citations = set()
    for t in cval["tests"]:
        citation = (t["file"], t["name"])
        if citation in seen_citations:
            fail(f"acceptance_cases.{cid}: duplicate test citation {t['name']} in {t['file']}")
        seen_citations.add(citation)
        check_test(t, f"acceptance_cases.{cid}")
        cited_tests += 1
    if cval["coverage"] == "covered" and not cval["tests"]:
        fail(f"acceptance_cases.{cid}: covered without a cited test")
for iid, ival in status["implementation_obligations"].items():
    for e in ival["evidence"]:
        check_evidence(e, f"implementation_obligations.{iid}")
for row in status["effect_kinds"]:
    if row["ref"] != "none":
        check_path_ref(row["ref"], f"effect_kinds.{row['effect']}")

known = (set(catalog["requirements"]) | set(catalog["acceptance_cases"]) | set(catalog["milestones"])
         | set(full_catalog["sections"]))
imp = set(status["implementation_obligations"])
for iid, ival in status["implementation_obligations"].items():
    for ref in ival["relates_to"]:
        if ref not in known:
            fail(f"implementation_obligations.{iid}.relates_to: unknown {ref}")
for ref in status["summary"]["headline_risks"] + [w["item"] for w in status["next_work"]]:
    if ref not in imp:
        fail(f"unknown obligation {ref}")
orders = [w["order"] for w in status["next_work"]]
if orders != list(range(1, len(orders) + 1)):
    fail("next_work orders must run 1..n without gaps")

# 7. HTTP coverage relocation
rows = list(csv.DictReader(open(f"{bundle}/HTTP-coverage-42db5275.csv")))
present = [r for r in rows if r["present_at_42db5275"] == "yes"]
for r in present:
    for col in ("declared_at", "mount_source", "handler_source"):
        ref = r[f"{col}_42db5275"]
        if not ref:
            continue
        path, _, ranges = ref.partition(":")
        if not ranges:
            check_path_ref(path, f"coverage {r['method']} {r['template']} {col}")
        for part in filter(None, ranges.split(",")):
            check_path_ref(f"{path}:{part}", f"coverage {r['method']} {r['template']} {col}")
inv = status["http_inventory"]
if len(present) != inv["implementation_declarations"]:
    fail(f"http_inventory.implementation_declarations={inv['implementation_declarations']} but CSV has {len(present)} present rows")
if len(rows) != inv["previous_contract_declarations"]:
    fail(f"http_inventory.previous_contract_declarations={inv['previous_contract_declarations']} but CSV has {len(rows)} rows")
covered_ids = [part.strip() for row in rows for part in row["operation_ids"].split(";") if part.strip()]
if len(covered_ids) != len(set(covered_ids)):
    fail("HTTP coverage operation_ids contain duplicates after wildcard expansion")

# 8. Every cleaned operation has a contract; live operations also appear in OpenAPI
contract = load("Endpoint-contract.yaml")["contract"]
openapi = load("Scarlett-HTTP.openapi.yaml")
ids = [c["id"] for c in contract]
if len(ids) != 563 or len(set(ids)) != 563 or load("Endpoint-contract.yaml")["operations"] != len(ids):
    fail(f"Endpoint-contract.yaml: expected 563 unique operations, found {len(ids)} ({len(set(ids))} unique)")
if set(covered_ids) != set(ids):
    fail(f"HTTP coverage operation IDs differ from the contract: missing={sorted(set(ids) - set(covered_ids))[:3]} extra={sorted(set(covered_ids) - set(ids))[:3]}")
api_ops = {(m.upper(), p) for p, item in openapi["paths"].items() for m in item
           if m in ("get", "post", "put", "patch", "delete", "options", "head")}
module_path = Path(bundle) / "ScarlettHTTP.tla"
http_tla = module_path.read_text(encoding="utf-8")
control_policy = runpy.run_path(str(Path(__file__).resolve().parent / "http/run_controls.py"))
try:
    operation_ids, model_members = control_policy["model_membership"](module_path, Path(bundle) / "http/families.yaml")
except (OSError, ValueError, TypeError, KeyError) as exc:
    fail(f"HTTP model: cannot establish operation family membership: {exc}")
    operation_ids, model_members = {}, {}
if set(operation_ids) != set(ids):
    fail("HTTP model: operation IDs differ from the endpoint contract")
for c in contract:
    live = c["availability"] != "retired"
    if live and (c["method"], c["path"]) not in api_ops:
        fail(f"contract {c['id']}: {c['method']} {c['path']} not in the OpenAPI document")
    if not live and (c["method"], c["path"]) in api_ops:
        fail(f"contract {c['id']}: retired but still in the OpenAPI document")
    for prop in c["model_properties"]:
        if not re.search(rf"^{prop} ==", http_tla, re.M):
            fail(f"contract {c['id']}: property {prop} not defined in ScarlettHTTP.tla")
    index = operation_ids.get(c["id"])
    expected_families = [family for family, members in model_members.items() if index in members]
    if not expected_families or c["model_families"] != expected_families:
        fail(f"contract {c['id']}: model families {c['model_families']} differ from {expected_families}")
    for g in c["gaps"]:
        for ref in re.findall(r"IMP-\d{3}", g):
            if ref not in imp:
                fail(f"contract {c['id']}: gap cites unknown {ref}")
live_contracts = [c for c in contract if c["availability"] != "retired"]
if len(api_ops) != len(live_contracts):
    fail(f"OpenAPI has {len(api_ops)} operations but the contract has {len(live_contracts)} live ones")

# 9. Historical run metadata matches its shipped artifacts
def read_text(path):
    try:
        with open(f"{bundle}/{path}") as fh:
            return fh.read()
    except OSError as exc:
        fail(f"model_checks: cannot read {path}: {exc}")
        return ""


def sha(path):
    try:
        with open(os.path.join(bundle, path), "rb") as fh:
            return hashlib.sha256(fh.read()).hexdigest()
    except OSError as exc:
        fail(f"model_checks: cannot hash {path}: {exc}")
        return None


def check_digest(record, key, path):
    if sha(path) != record.get(key):
        fail(f"model_checks: {path} {key} differs from the shipped file")


mc = catalog["model_checks"]
check_digest(mc, "module_sha256", mc["module"])
for run in mc["runs"]:
    check_digest(run, "configuration_sha256", run["configuration"])
    check_digest(run, "log_sha256", run["log"])
    text = read_text(run["log"])
    matches = re.findall(r"([\d,]+) states generated(?: \([^)]*\))?, ([\d,]+) distinct states found(?: \([^)]*\))?, ([\d,]+) states left on queue", text)
    depths = re.findall(r"depth of the complete state graph search is (\d+)", text)
    if not matches:
        fail(f"model_checks: {run['log']} has no TLC state summary")
    else:
        generated, distinct, left = (int(value.replace(",", "")) for value in matches[-1])
        if (run["generated"], run["distinct"], left) != (generated, distinct, 0):
            fail(f"model_checks: {run['log']} state counts or queue do not match its record")
    if not depths or run["depth"] != int(depths[-1]):
        fail(f"model_checks: {run['log']} depth does not match its record")
    if run["result"] != "passed" or "Error:" in text or "No error has been found" not in text:
        fail(f"model_checks: {run['log']} is not a clean pass")

for run in mc["bounded_runs"]:
    check_digest(run, "configuration_sha256", run["configuration"])
    check_digest(run, "log_sha256", run["log"])
    configuration = read_text(run["configuration"])
    configured_spec = re.search(r"^SPECIFICATION\s+(\S+)", configuration, re.M)
    configured_properties = []
    for key in ("INVARIANTS", "INVARIANT", "PROPERTIES", "PROPERTY"):
        for match in re.finditer(rf"^{key}\s+(.+)$", configuration, re.M):
            configured_properties.extend(match.group(1).split())
    if not configured_spec or configured_spec.group(1) != run["specification"]:
        fail(f"model_checks: {run['configuration']} specification differs from its record")
    if configured_properties != run["properties"]:
        fail(f"model_checks: {run['configuration']} properties differ from its record")
    text = read_text(run["log"])
    if "Error:" in text:
        fail(f"model_checks: {run['log']} reports an error")
    if run["result"] == "no violation in bounded simulation":
        generated = re.search(r"The number of states generated:\s*([\d,]+)", text)
        traces = re.search(r"([\d,]+) traces generated \(trace length: mean=[\d.]+, var\(x\)=[\d.]+, sd=[\d.]+\)", text)
        if run["distinct"] is not None or run["depth"] is not None or not generated or not traces:
            fail(f"model_checks: {run['log']} is not represented as a bounded simulation")
        elif run["generated"] != int(generated.group(1).replace(",", "")):
            fail(f"model_checks: {run['log']} generated count does not match its record")
        elif run.get("bounded_limits", {}).get("traces") != int(traces.group(1).replace(",", "")):
            fail(f"model_checks: {run['log']} trace limit does not match its record")
        elif run.get("bounded_limits", {}).get("steps") != 200 or "trace length:" not in text:
            fail(f"model_checks: {run['log']} trace bounds do not match its record")
        numbers = {int(token.replace(",", "")) for token in re.findall(r"\b\d+(?:,\d{3})*\b", run["note"])}
        if ("distinct-state count" not in run["note"] or "exhaustive" not in run["note"]
                or not {run["bounded_limits"]["traces"], run["bounded_limits"]["steps"]} <= numbers):
            fail(f"model_checks: {run['log']} note omits simulation limits")
    elif run["result"] == "no violation in bounded exploration":
        matches = re.findall(r"([\d,]+) states generated(?: \([^)]*\))?, ([\d,]+) distinct states found(?: \([^)]*\))?, ([\d,]+) states left on queue", text)
        if not matches:
            fail(f"model_checks: {run['log']} has no TLC state summary")
        else:
            generated, distinct, left = (int(value.replace(",", "")) for value in matches[-1])
            if (run["generated"], run["distinct"], left) != (generated, distinct, 0):
                fail(f"model_checks: {run['log']} state counts or queue differ from its record")
    else:
        fail(f"model_checks: unsupported bounded result {run['result']!r}")

if len(mc["controls"]) != 36:
    fail(f"model_checks: expected 36 shipped lifecycle controls, found {len(mc['controls'])}")

for control in mc["controls"]:
    check_digest(control, "configuration_sha256", control["configuration"])
    check_digest(control, "log_sha256", control["log"])
    text = read_text(control["log"])
    marker = f"Error: Invariant {control['violated']} is violated"
    if control["result"] != "detected" or marker not in text:
        fail(f"model_checks: {control['log']} does not report invariant {control['violated']}")

mutation = mc["catalog_mutation"]
check_digest(mutation, "diff_sha256", mutation["diff"])
check_digest(mutation, "configuration_sha256", mutation["configuration"])
check_digest(mutation, "log_sha256", mutation["log"])
if mutation["result"] != "CatalogOK rejected contradiction" or not re.search(r"Error: Assumption line \d+.* is false", read_text(mutation["log"])):
    fail("model_checks: catalog mutation did not reject the contradiction")
if "not shipped" not in mutation.get("mutant_note", ""):
    fail("model_checks: historical mutant digest must say that the mutant source is not shipped")

http = mc["http"]
http_revision = http.get("module_revision")
if http_revision is None:
    check_digest(http, "module_sha256", http["module"])
elif not isinstance(http_revision, str) or not re.fullmatch(r"[a-f0-9]{40}", http_revision):
    fail("model_checks: historical HTTP module_revision must be a full Git commit ID")
else:
    historical_module = subprocess.run(
        ["git", "-C", repo, "show", f"{http_revision}:verification/scarlett-v4/{http['module']}"],
        capture_output=True,
    )
    if historical_module.returncode or hashlib.sha256(historical_module.stdout).hexdigest() != http["module_sha256"]:
        fail(f"model_checks: {http['module']} module_sha256 differs from revision {http_revision}")
check_digest(http, "results_sha256", http["results"])
check_digest(http, "asbuilt_results_sha256", http["asbuilt_results"])
families = load_yaml_unique(f"{bundle}/http/families.yaml")["families"]
if http["families"] != len(families):
    fail("model_checks: HTTP family count differs from http/families.yaml")


def result_rows(path):
    rows = []
    for line in read_text(path).splitlines():
        parts = line.split(None, 3)
        if not parts or parts[0] == "DONE":
            continue
        if len(parts) != 4:
            fail(f"model_checks: malformed result row in {path}: {line!r}")
            continue
        try:
            family = int(parts[0])
            distinct = None if parts[2] == "?" else int(parts[2].replace(",", ""))
        except ValueError:
            fail(f"model_checks: malformed result row in {path}: {line!r}")
            continue
        rows.append((family, distinct, parts[3].strip()))
    return rows


contract_rows = result_rows(http["results"])
asbuilt_rows = result_rows("checks/http/asbuilt-results.txt")
for mode, rows in (("contract", contract_rows), ("asbuilt", asbuilt_rows)):
    if [row[0] for row in rows] != list(range(1, len(families) + 1)):
        fail(f"model_checks: {mode} results do not cover each family exactly once")
    for family, distinct, result in rows:
        text = read_text(f"checks/http/{mode}/f{family}.log")
        if result == "ok" and ("Error:" in text or "0 states left on queue" not in text):
            fail(f"model_checks: {mode} family {family} is not a clean pass")
        if result != "ok" and (result not in text or "Error:" not in text):
            fail(f"model_checks: {mode} family {family} does not report {result}")
if http["contract_passed"] != sum(result == "ok" for _, _, result in contract_rows):
    fail("model_checks: HTTP contract passed count differs from contract results")
if http["contract_distinct"] != sum(distinct or 0 for _, distinct, _ in contract_rows):
    fail("model_checks: HTTP contract distinct count differs from contract results")
if http["asbuilt_passed"] != sum(result == "ok" for _, _, result in asbuilt_rows):
    fail("model_checks: HTTP as-built passed count differs from as-built results")
if http["asbuilt_distinct"] != sum(distinct or 0 for _, distinct, _ in asbuilt_rows):
    fail("model_checks: HTTP as-built distinct count differs from as-built results")
failed = [family for family, _, result in asbuilt_rows if result != "ok"]
if http["asbuilt_failed_families"] != failed:
    fail("model_checks: HTTP as-built failed families differ from as-built results")

def reject_duplicate_json_keys(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON key {key!r}")
        result[key] = value
    return result

try:
    with open(f"{bundle}/http/controls.yaml", encoding="utf-8") as controls_file:
        declared_controls = yaml.load(controls_file, Loader=UniqueKeyLoader)
    if not isinstance(declared_controls, dict) or not declared_controls:
        raise ValueError("expected a nonempty control map")
except (OSError, ValueError, yaml.YAMLError) as exc:
    fail(f"model_checks: cannot load unique HTTP control records: {exc}")
    declared_controls = {}
http_controls = {}
for fault, record in declared_controls.items():
    if not isinstance(fault, str) or not re.fullmatch(r"[a-z0-9-]+", fault):
        fail(f"model_checks: invalid HTTP control name {fault!r}")
        continue
    if not isinstance(record, list) or len(record) != 2:
        fail(f"model_checks: HTTP control {fault} must specify expected property and family")
        continue
    expected, family = record
    if type(family) is not int or not model_members.get(family):
        fail(f"model_checks: HTTP control {fault} has invalid family {family!r}")
        continue
    if not isinstance(expected, str) or expected not in control_policy["PROPERTIES"]:
        fail(f"model_checks: HTTP control {fault} has invalid expected property {expected!r}")
        continue
    http_controls[fault] = record


def load_json_unique(path, label):
    try:
        with open(path, encoding="utf-8") as fh:
            return json.load(fh, object_pairs_hook=reject_duplicate_json_keys)
    except (OSError, ValueError) as exc:
        fail(f"HTTP controls: cannot load {label}: {exc}")
        return None


def file_digest(path, label):
    try:
        hasher = hashlib.sha256()
        with open(path, "rb") as fh:
            for block in iter(lambda: fh.read(1024 * 1024), b""):
                hasher.update(block)
        return hasher.hexdigest()
    except OSError as exc:
        fail(f"HTTP controls: cannot read {label}: {exc}")
        return None


def read_text_path(path):
    try:
        with open(path, encoding="utf-8", newline="") as fh:
            return fh.read()
    except (OSError, UnicodeError) as exc:
        fail(f"HTTP controls: cannot read {path}: {exc}")
        return ""


try:
    common_root = os.path.commonpath((bundle, http_control_evidence))
    same_root = common_root in (bundle, http_control_evidence)
except ValueError:
    same_root = False
if same_root:
    fail("HTTP controls: fresh evidence root must be outside the bundle")
run_path = Path(http_control_evidence) / "run.json"
run = load_json_unique(run_path, "fresh run receipt") if run_path.is_file() and not run_path.is_symlink() else None
if not isinstance(run, dict):
    run = {}
if (type(run.get("schema")) is not int or run["schema"] != 1
        or not isinstance(run.get("run_id"), str)
        or not re.fullmatch(r"[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}", run["run_id"])):
    fail("HTTP controls: fresh run receipt has an invalid schema or run_id")
if run.get("controls") != list(http_controls):
    fail("HTTP controls: fresh run receipt control set/order differs from controls.yaml")
if run.get("controls_sha256") != file_digest(os.path.join(bundle, "http/controls.yaml"), "controls.yaml"):
    fail("HTTP controls: fresh run is stale for current controls.yaml")
if run.get("mkcfg_sha256") != file_digest(os.path.join(bundle, "http/mkcfg.sh"), "mkcfg.sh"):
    fail("HTTP controls: fresh run is stale for current mkcfg.sh")
if run.get("module_sha256") != file_digest(os.path.join(bundle, "ScarlettHTTP.tla"), "ScarlettHTTP.tla"):
    fail("HTTP controls: fresh run is stale for current ScarlettHTTP.tla")
if run.get("families_sha256") != file_digest(os.path.join(bundle, "http/families.yaml"), "http/families.yaml"):
    fail("HTTP controls: fresh run is stale for current family catalog")
if run.get("runner_sha256") != file_digest(os.path.join(bundle, "http/run_controls.py"), "http/run_controls.py"):
    fail("HTTP controls: fresh run is stale for current runner")
if run.get("validator_sha256") != file_digest(os.path.join(bundle, "validate_v4.py"), "validate_v4.py"):
    fail("HTTP controls: fresh run is stale for current validator")
source_paths = [os.path.join(bundle, path) for path in
                ("http/controls.yaml", "http/mkcfg.sh", "ScarlettHTTP.tla", "http/families.yaml", "http/run_controls.py", "validate_v4.py")]
try:
    newest_source_mtime_ns = max(os.stat(path).st_mtime_ns for path in source_paths)
except OSError as exc:
    fail(f"HTTP controls: cannot determine source freshness: {exc}")
    newest_source_mtime_ns = 0
try:
    run_started, run_completed = run["started_ns"], run["completed_ns"]
    if (type(run_started) is not int or type(run_completed) is not int
            or not newest_source_mtime_ns < run_started < run_completed <= time.time_ns()):
        raise ValueError("invalid run time range")
except (KeyError, TypeError, ValueError):
    fail("HTTP controls: fresh run receipt has invalid timestamps")
    run_started, run_completed = 0, 0
if not isinstance(run.get("tla2tools"), str) or not os.path.isabs(run["tla2tools"]):
    fail("HTTP controls: fresh run receipt has no absolute TLC JAR path")
elif run.get("tla2tools_sha256") != file_digest(run["tla2tools"], "TLC JAR"):
    fail("HTTP controls: TLC JAR is missing or differs from the run receipt")
else:
    try:
        jar_mtime_ns = os.stat(run["tla2tools"]).st_mtime_ns
    except OSError as exc:
        fail(f"HTTP controls: cannot stat TLC JAR: {exc}")
    else:
        if jar_mtime_ns != run.get("tla2tools_mtime_ns"):
            fail("HTTP controls: TLC JAR is stale for this evidence run")
if type(run.get("timeout_seconds")) is not int or run["timeout_seconds"] != control_policy["TIMEOUT_SECONDS"]:
    fail("HTTP controls: fresh run timeout differs from runner policy")
if run.get("failed_controls") != []:
    fail("HTTP controls: runner reports missing or failed detections")
if not isinstance(run.get("tla2tools_sha256"), str) or not re.fullmatch(r"[0-9a-f]{64}", run["tla2tools_sha256"]):
    fail("HTTP controls: fresh run has an invalid TLC JAR digest")
try:
    actual_dirs = sorted(name for name in os.listdir(http_control_evidence)
                         if os.path.isdir(os.path.join(http_control_evidence, name)))
except OSError as exc:
    fail(f"HTTP controls: cannot list fresh evidence root: {exc}")
    actual_dirs = []
if actual_dirs != sorted(http_controls):
    fail("HTTP controls: fresh output root must contain exactly one output directory per control")
try:
    actual_entries = set(os.listdir(http_control_evidence))
    if actual_entries != set(http_controls) | {"run.json"}:
        fail("HTTP controls: fresh output root contains missing or unexpected entries")
    if any(os.path.islink(os.path.join(http_control_evidence, name))
           for name in set(http_controls) | {"run.json"}):
        fail("HTTP controls: fresh output root contains symlinked evidence")
except OSError as exc:
    fail(f"HTTP controls: cannot inspect fresh evidence root: {exc}")
previous_completed = run_started
for fault, (expected, family) in http_controls.items():
    evidence = os.path.join(http_control_evidence, fault)
    if not os.path.isdir(evidence) or os.path.islink(evidence):
        fail(f"HTTP controls: {fault} evidence must be a real directory")
        continue
    cfg_path = os.path.join(evidence, "config.cfg")
    log_path = os.path.join(evidence, "run.log")
    receipt_path = os.path.join(evidence, "receipt.json")
    if not os.path.isfile(receipt_path) or os.path.islink(receipt_path) or os.path.getsize(receipt_path) == 0:
        fail(f"HTTP controls: {fault} receipt is missing, empty or a symlink")
        continue
    receipt = load_json_unique(receipt_path, f"{fault} receipt")
    if not isinstance(receipt, dict):
        fail(f"HTTP controls: {fault} receipt is not an object")
        continue
    if type(receipt.get("schema")) is not int or receipt["schema"] != 1 or receipt.get("run_id") != run.get("run_id"):
        fail(f"HTTP controls: {fault} receipt is missing, stale or belongs to another run")
    if not all(os.path.isfile(path) and not os.path.islink(path) and os.path.getsize(path) > 0
               for path in (cfg_path, log_path)):
        fail(f"HTTP controls: {fault} exact config or TLC log is missing, empty or a symlink")
        continue
    if (type(receipt.get("family")) is not int
            or (receipt.get("fault"), receipt.get("property"), receipt["family"], receipt.get("mode"))
            != (fault, expected, family, "contract")):
        fail(f"HTTP controls: {fault} receipt has the wrong fault/property/family/mode")
    try:
        started, completed = receipt["started_ns"], receipt["completed_ns"]
        if (type(started) is not int or type(completed) is not int
                or not (previous_completed <= started < completed <= run_completed)):
            raise ValueError("outside fresh run time range")
        previous_completed = completed
    except (KeyError, TypeError, ValueError):
        fail(f"HTTP controls: {fault} receipt has invalid or stale timestamps")
    if read_text_path(cfg_path) != control_policy["control_config"](family, fault):
        fail(f"HTTP controls: {fault} config differs from exact contract-mode mkcfg output")
    cfg_hash = file_digest(cfg_path, f"{fault} config")
    log_hash = file_digest(log_path, f"{fault} log")
    if receipt.get("config_sha256") != cfg_hash or receipt.get("log_sha256") != log_hash:
        fail(f"HTTP controls: {fault} receipt digests do not bind the exact config and log")
    text = read_text_path(log_path)
    if receipt.get("timed_out") is not False or receipt.get("expected_failure_detected") is not True:
        fail(f"HTTP controls: {fault} did not exit on a completed expected failure")
    error = control_policy["detection_error"](text, expected, model_members[family],
                                              receipt.get("returncode"), module_path)
    if error is not None:
        fail(f"HTTP controls: {fault}: {error}")
    expected_cfg_command = ["bash", "http/mkcfg.sh", str(family), "contract", fault]
    if receipt.get("cfg_command") != expected_cfg_command:
        fail(f"HTTP controls: {fault} receipt has a wrong mkcfg invocation")
    command = receipt.get("command")
    expected_command = ["java", "-Xmx1500m", "-XX:+UseParallelGC", "-cp", run.get("tla2tools"),
                        "tlc2.TLC", "-noGenerateSpecTE", "-workers", "1", "-metadir",
                        os.path.join(evidence, ".tlc-meta"), "-config", cfg_path, "ScarlettHTTP"]
    if command != expected_command:
        fail(f"HTTP controls: {fault} receipt has a wrong TLC invocation")
    try:
        actual_files = set(os.listdir(evidence))
        allowed_files = {"config.cfg", "run.log", "receipt.json", ".tlc-meta"}
        if not {"config.cfg", "run.log", "receipt.json"}.issubset(actual_files) or actual_files - allowed_files:
            fail(f"HTTP controls: {fault} output directory has missing or unexpected entries {sorted(actual_files)}")
        meta_path = os.path.join(evidence, ".tlc-meta")
        if ".tlc-meta" in actual_files and (os.path.islink(meta_path) or not os.path.isdir(meta_path)):
            fail(f"HTTP controls: {fault} TLC metadata is not a directory")
    except OSError as exc:
        fail(f"HTTP controls: cannot inspect {fault} output directory: {exc}")

manifest_paths = set()
for line in read_text("SHA256SUMS").splitlines():
    if not line:
        continue
    parts = line.split("  ", 1)
    if len(parts) != 2:
        fail(f"SHA256SUMS: malformed line {line!r}")
        continue
    digest, path = parts
    if path.startswith("/") or ".." in path.split("/"):
        fail(f"SHA256SUMS: path is not bundle-relative: {path}")
    elif path == "SHA256SUMS" or path in manifest_paths:
        fail(f"SHA256SUMS: repeated or recursive path: {path}")
    else:
        manifest_paths.add(path)
    if sha(path) != digest:
        fail(f"SHA256SUMS: {path} digest differs from the shipped file (integrity only; this manifest does not establish provenance or authenticity)")

expected_paths = set()
for root, dirs, files in os.walk(bundle):
    dirs[:] = [name for name in dirs if name != ".git"]
    for name in files:
        relative = os.path.relpath(os.path.join(root, name), bundle).replace(os.sep, "/")
        if relative != "SHA256SUMS":
            expected_paths.add(relative)
if manifest_paths != expected_paths:
    fail(f"SHA256SUMS: entries differ from the shipped package: missing={sorted(expected_paths - manifest_paths)[:3]} extra={sorted(manifest_paths - expected_paths)[:3]}")

# 10. The master document carries every operation and the shipped TLA+ sources verbatim
master = open(f"{bundle}/ScarlettFactory.md").read()
missing = [i for i in ids if f"`{i}`" not in master]
if missing:
    fail(f"ScarlettFactory.md: {len(missing)} operations missing from Appendix C, e.g. {missing[:3]}")
for f in ("ScarlettFactory.tla", "ScarlettHTTP.tla"):
    if open(f"{bundle}/{f}").read().rstrip() not in master:
        fail(f"ScarlettFactory.md: embedded {f} differs from the shipped file")

print(json.dumps({
    "baseline": commit[:8],
    "requirements": len(status["requirements"]),
    "acceptance_cases": len(status["acceptance_cases"]),
    "cited_case_tests": cited_tests,
    "coverage_rows_checked": len(present),
    "http_operations": len(ids),
    "failures": len(failures),
}, indent=1))
for f in failures:
    print("FAIL", f)
sys.exit(1 if failures else 0)
