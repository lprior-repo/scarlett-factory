#!/usr/bin/env python3
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time
import uuid

import yaml


TIMEOUT_SECONDS = 900


class UniqueKeyLoader(yaml.SafeLoader):
    pass


def _unique_yaml_mapping(loader, node, deep=False):
    result = {}
    for key_node, value_node in node.value:
        key = loader.construct_object(key_node, deep=deep)
        if key in result:
            raise ValueError(f"duplicate YAML key {key!r}")
        result[key] = loader.construct_object(value_node, deep=deep)
    return result


UniqueKeyLoader.add_constructor(yaml.resolver.BaseResolver.DEFAULT_MAPPING_TAG, _unique_yaml_mapping)


def digest(path):
    hasher = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            hasher.update(block)
    return hasher.hexdigest()


INVARIANTS = (
    "HTypeOK HMutationsGated HReadsPure HRefusalHasNoEffect "
    "HUnavailableHasNoEffect HRequestIdOnce HNoOrphans HNaturalKeyUnique "
    "HExternalAtMostOnce HStreamsBounded"
)
TEMPORAL = "HExternalResolves"
POSTCONDITION = "HEveryOperationServes"
PROPERTIES = {*INVARIANTS.split(), TEMPORAL, POSTCONDITION}


def control_config(family, fault):
    return (
        "SPECIFICATION Spec\n"
        f"CONSTANTS Family = {family}\n"
        '          Mode = "contract"\n'
        f'          Fault = "{fault}"\n'
        f"INVARIANTS {INVARIANTS}\n"
        f"PROPERTIES {TEMPORAL}\n"
        f"POSTCONDITION {POSTCONDITION}\n"
    )


def model_membership(module_path, families_path):
    model = module_path.read_text(encoding="utf-8")

    def rows(name):
        match = re.search(rf"^{name} == <<\n(.+?)\n  >>$", model, re.M | re.S)
        if not match:
            raise ValueError(f"missing {name} tuple in ScarlettHTTP")
        return [line.strip().removesuffix(",") for line in match[1].splitlines()]

    operation_ids = {}
    nodes = []
    for index, row in enumerate(rows("Ops"), 1):
        identity = re.match(r'\[id \|-> ("(?:[^"\\]|\\.)*"),', row)
        node = re.search(r', node \|-> ("(?:[^"\\]|\\.)*"), kind \|-> ', row)
        if not identity or not node:
            raise ValueError("operation row is missing its ID or resource node")
        operation_id = json.loads(identity[1])
        if operation_id in operation_ids:
            raise ValueError(f"duplicate ScarlettHTTP operation ID: {operation_id}")
        operation_ids[operation_id] = index
        nodes.append(json.loads(node[1]))
    families = []
    for row in rows("Families"):
        if not row.startswith("{") or not row.endswith("}"):
            raise ValueError("invalid family row in ScarlettHTTP")
        families.append(json.loads("[" + row[1:-1] + "]"))
    catalog = yaml.load(families_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
    if not families or families[0] != [] or families != catalog["families"]:
        raise ValueError("family catalog does not match the generated model")
    if not re.search(
        r'^FamOps == IF Family = 1 THEN \{o \\in OpIds : Ops\[o\]\.node = "/"\}'
        r' ELSE \{o \\in OpIds : Ops\[o\]\.node \\in FamNodes\}$', model, re.M
    ):
        raise ValueError("unsupported FamOps definition")
    return operation_ids, {
        family: {op for op, node in enumerate(nodes, 1)
                 if node in (["/"] if family == 1 else members)}
        for family, members in enumerate(families, 1)
    }


def detection_error(log, property_name, members, returncode, module_path):
    if not members or property_name not in PROPERTIES:
        return "invalid family membership or property"
    if property_name == POSTCONDITION:
        code, expected, intro = 10, None, None
    elif property_name == TEMPORAL:
        code = 13
        expected = f"Error: Temporal property {property_name} was violated."
        intro = "Error: The following behavior constitutes a counter-example:"
    else:
        code = 12
        expected = f"Error: Invariant {property_name} is violated."
        intro = "Error: The behavior up to this point is:"
    if type(returncode) is not int or returncode != code:
        return f"expected TLC exit {code}, got {returncode!r}"
    lines = log.splitlines()
    if (not lines or not lines[0].startswith("TLC2 Version ")
            or f"Parsing file {module_path}" not in lines
            or not re.fullmatch(r"Finished in .+ at \(.+\)", lines[-1])):
        return "missing TLC startup, model source or completion"
    errors = [(i, line) for i, line in enumerate(lines) if line.startswith("Error:")]
    postcondition = (
        rf"Error: Postcondition {POSTCONDITION} at line \d+, col \d+ to line \d+, col \d+"
        r" of module ScarlettHTTP is false\."
    )
    if property_name == POSTCONDITION:
        if (len(errors) != 1 or not re.fullmatch(postcondition, errors[0][1])
                or not any(re.fullmatch(
                    r"[1-9]\d* states generated, [1-9]\d* distinct states found, 0 states left on queue\.",
                    line,
                ) for line in lines[errors[0][0] + 1:])):
            return "missing exact postcondition failure on a completed state space"
        return None
    if (len(errors) not in (2, 3) or errors[0][1] != expected
            or errors[1][1] != intro
            or any(lines[errors[0][0] + 1:errors[1][0]])
            or (len(errors) == 3 and not re.fullmatch(postcondition, errors[2][1]))):
        return "wrong primary failure or unexpected TLC error"
    trace = lines[errors[1][0] + 1:errors[2][0] if len(errors) == 3 else len(lines)]
    states = [line for line in trace if line.startswith(("State ", "Back to state "))]
    if not states or states[0] != "State 1: <Initial predicate>":
        return "missing initial counterexample state"
    calls = [line for line in states if re.match(r"(?:State|Back to state) \d+: <Call\b", line)]
    if not calls:
        return "counterexample has no operation calls"
    for call in calls:
        match = re.fullmatch(
            r'(?:State|Back to state) \d+: <Call\(([1-9]\d*),"[^"]+",[1-9]\d*\)'
            r" line \d+, col \d+ to line \d+, col \d+ of module ScarlettHTTP>", call,
        )
        if not match or int(match[1]) not in members:
            return f"invalid or out-of-family operation in counterexample: {call}"
    return None


def main():
    if len(sys.argv) != 2:
        raise SystemExit("usage: http/run_controls.py FRESH_OUTPUT_ROOT")
    bundle = Path.cwd().resolve()
    requested_root = Path(sys.argv[1]).expanduser()
    if requested_root.exists() or requested_root.is_symlink():
        raise SystemExit(f"fresh evidence output already exists: {requested_root}")
    root = requested_root.resolve()
    if os.path.commonpath((str(bundle), str(root))) in (str(bundle), str(root)):
        raise SystemExit("evidence root must not overlap the bundle")
    jar = os.environ.get("TLA2TOOLS")
    if not jar:
        raise SystemExit("TLA2TOOLS must name the tla2tools JAR")
    jar = str(Path(jar).expanduser().resolve())
    jar_path = Path(jar)
    if not jar_path.is_file():
        raise SystemExit(f"TLA2TOOLS does not name a file: {jar}")
    controls_path = bundle / "http/controls.yaml"
    mkcfg_path = bundle / "http/mkcfg.sh"
    module_path = bundle / "ScarlettHTTP.tla"
    families_path = bundle / "http/families.yaml"
    validator_path = bundle / "validate_v4.py"
    controls = yaml.load(controls_path.read_text(encoding="utf-8"), Loader=UniqueKeyLoader)
    _, members = model_membership(module_path, families_path)
    if not isinstance(controls, dict) or not controls:
        raise SystemExit("http/controls.yaml must contain control records")
    for fault, record in controls.items():
        if (not isinstance(fault, str) or not re.fullmatch(r"[a-z0-9-]+", fault)
                or not isinstance(record, list) or len(record) != 2
                or not isinstance(record[0], str) or record[0] not in PROPERTIES
                or type(record[1]) is not int or not members.get(record[1])):
            raise SystemExit(f"invalid HTTP control record: {fault!r}")
    started_ns = time.time_ns()
    root.mkdir(parents=True, exist_ok=False)
    run_id = str(uuid.uuid4())
    manifest = {
        "schema": 1,
        "run_id": run_id,
        "started_ns": started_ns,
        "controls": list(controls),
        "controls_sha256": digest(controls_path),
        "mkcfg_sha256": digest(mkcfg_path),
        "module_sha256": digest(module_path),
        "families_sha256": digest(families_path),
        "runner_sha256": digest(Path(__file__).resolve()),
        "validator_sha256": digest(validator_path),
        "tla2tools": jar,
        "tla2tools_sha256": digest(jar_path),
        "timeout_seconds": TIMEOUT_SECONDS,
        "tla2tools_mtime_ns": jar_path.stat().st_mtime_ns,
    }
    (root / "run.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    failures = []
    for fault, (property_name, family) in controls.items():
        evidence = root / fault
        evidence.mkdir()
        cfg_path = evidence / "config.cfg"
        log_path = evidence / "run.log"
        meta_path = evidence / ".tlc-meta"
        cfg_command = ["bash", "http/mkcfg.sh", str(family), "contract", fault]
        cfg = subprocess.run(
            cfg_command,
            cwd=bundle, check=True, capture_output=True, text=True,
        ).stdout
        if cfg != control_config(family, fault):
            raise SystemExit(f"http/mkcfg.sh produced an unexpected config for {fault}")
        cfg_path.write_text(cfg, encoding="utf-8")
        command = [
            "java", "-Xmx1500m", "-XX:+UseParallelGC", "-cp", jar,
            "tlc2.TLC", "-noGenerateSpecTE", "-workers", "1",
            "-metadir", str(meta_path), "-config", str(cfg_path), "ScarlettHTTP",
        ]
        fault_started_ns = time.time_ns()
        timed_out = False
        try:
            result = subprocess.run(
                command,
                cwd=bundle,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                text=True,
                timeout=TIMEOUT_SECONDS,
                check=False,
            )
            returncode = result.returncode
            output = result.stdout
        except subprocess.TimeoutExpired as exc:
            timed_out = True
            returncode = None
            partial = exc.stdout
            output = (partial.decode(errors="replace") if isinstance(partial, bytes) else (partial or ""))
            output += f"\nTLC timed out after {TIMEOUT_SECONDS} seconds\n"
        log_path.write_text(output, encoding="utf-8")
        completed_ns = time.time_ns()
        error = ("TLC timed out" if timed_out else
                 detection_error(output, property_name, members[family], returncode, module_path))
        detected = error is None
        receipt = {
            "schema": 1,
            "run_id": run_id,
            "fault": fault,
            "property": property_name,
            "family": family,
            "mode": "contract",
            "started_ns": fault_started_ns,
            "completed_ns": completed_ns,
            "returncode": returncode,
            "timed_out": timed_out,
            "expected_failure_detected": detected,
            "config_sha256": digest(cfg_path),
            "log_sha256": digest(log_path),
            "cfg_command": cfg_command,
            "command": command,
        }
        (evidence / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n", encoding="utf-8")
        if not detected:
            failures.append(fault)
            print(f"FAIL {fault}: {property_name}, family {family}: {error}", file=sys.stderr)
        else:
            print(f"DETECTED {fault}: {property_name}, family {family}")
    manifest["completed_ns"] = time.time_ns()
    manifest["failed_controls"] = failures
    (root / "run.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")
    if failures:
        raise SystemExit(f"{len(failures)} HTTP controls failed; evidence: {root}")
    print(f"all {len(controls)} HTTP controls detected; evidence: {root}")


if __name__ == "__main__":
    main()
