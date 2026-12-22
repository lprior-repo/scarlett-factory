"""Assemble the Scarlett v4 bundle, record every run, build Requirements and the master document, validate, zip."""
import collections
import copy
import glob
import hashlib
import json
import os
import re
import shutil
import subprocess

import yaml

B = "."
T = "."
E = "./http"
V = "./tools"
V3 = "./historical-v3-source"
LC = "./checks"
NEW = "42db5275b5b7662dad856f82d5b56b9e70ce7832"
JAR = "$TLA2TOOLS"
CONTROL_RUNNER = open(f"{B}/http/run_controls.py", encoding="utf-8").read()
VALIDATOR_SOURCE = open(f"{B}/validate_v4.py", encoding="utf-8").read()


def cp(src, dst):
    os.makedirs(os.path.dirname(f"{B}/{dst}") or B, exist_ok=True)
    shutil.copyfile(src, f"{B}/{dst}")


def sha_file(p):
    return hashlib.sha256(open(p, "rb").read()).hexdigest()


# ------------------------------------------------------------------ 1. copy sources
for old in ("checks", "controls", "http", "tools"):
    shutil.rmtree(f"{B}/{old}", ignore_errors=True)
LIFECYCLE_CFGS = ["ScarlettFactory", "Three", "Contention", "Four", "FourSimulate", "Scheduler", "Rollout", "Evidence"]
cp(f"{T}/ScarlettFactory.tla", "ScarlettFactory.tla")
for c in LIFECYCLE_CFGS:
    cp(f"{T}/{c}.cfg", f"{c}.cfg")
for f in glob.glob(f"{T}/controls/*"):
    cp(f, f"controls/{os.path.basename(f)}")
cp(f"{E}/model/ScarlettHTTP.tla", "ScarlettHTTP.tla")
cp(f"{E}/families.yaml", "http/families.yaml")
cp(f"{E}/model/mkcfg.sh", "http/mkcfg.sh")
open(f"{B}/http/run_family.sh", "w").write("""#!/bin/bash
# run_family.sh FAMILY MODE FAULT OUTDIR -- run from the bundle root; set TLA2TOOLS to the TLC jar.
F=$1; M=$2; X=$3; O=$4; mkdir -p $O
http/mkcfg.sh $F $M $X > $O/f$F.cfg
timeout 900 java -Xmx1500m -XX:+UseParallelGC -cp "$TLA2TOOLS" tlc2.TLC -noGenerateSpecTE -workers 1 \\
  -metadir /tmp/m-$M-$X-$F -config $O/f$F.cfg ScarlettHTTP > $O/f$F.log 2>&1
rc=$?; rm -rf /tmp/m-$M-$X-$F
st=$(grep -oE '[0-9,]+ distinct states found, 0 states left' $O/f$F.log | tail -1 | cut -d' ' -f1)
err=$(grep -m1 -oE 'Invariant [A-Za-z]+ is violated|Temporal properties were violated|Postcondition [A-Za-z]+|[Dd]eadlock reached|Assumption.*false' $O/f$F.log)
echo "$F $rc ${st:-?} ${err:-ok}" >> $O/results.txt
""")
open(f"{B}/http/run_mode.sh", "w").write("""#!/bin/bash
# run_mode.sh MODE [OUTDIR] -- MODE is contract or asbuilt. Run from the bundle root.
O=${2:-out/$1}; rm -rf $O; mkdir -p $O
N=$(python3 -c "import yaml;print(len(yaml.safe_load(open('http/families.yaml'))['families']))")
for f in $(seq 1 $N); do http/run_family.sh $f $1 none $O; done
echo DONE >> $O/results.txt
""")
open(f"{B}/http/run_controls.py", "w").write(CONTROL_RUNNER)
for f in ("run_family.sh", "run_mode.sh", "run_controls.py", "mkcfg.sh"):
    os.chmod(f"{B}/http/{f}", 0o755)
cp(f"{E}/controls.yaml", "http/controls.yaml")
open(f"{B}/http/example-family-23-contract.cfg", "w").write(
    subprocess.run([f"{E}/model/mkcfg.sh", "23", "contract", "none"], capture_output=True, text=True).stdout)
cp(f"{E}/classification.yaml", "http/classification.yaml")
cp(f"{E}/ops_table.yaml", "http/ops_table.yaml")
cp(f"{E}/Endpoint-contract.yaml", "Endpoint-contract.yaml")
for f in ("Implementation-status.yaml", "Implementation-status.schema.yaml", "Path-map.yaml",
          "HTTP-coverage-42db5275.csv", "validate_v4.py"):
    cp(f"{V}/{f}", f)
open(f"{B}/validate_v4.py", "w", encoding="utf-8").write(VALIDATOR_SOURCE)
for f in ("factory-legacy-api-schema.json", "factory-openapi-original.json"):
    cp(f"{V3}/{f}", f)
TOOLS = {f"{T}/yaml2tla.py": "yaml2tla.py", f"{T}/build_v4_catalog.py": "build_v4_catalog.py",
         f"{T}/build_v4_tla.py": "build_v4_tla.py", f"{T}/cateq.py": "cateq.py",
         f"{E}/build_table.py": "build_table.py", f"{E}/gen_http_tla.py": "gen_http_tla.py",
         f"{E}/export_contract.py": "export_contract.py", f"{E}/check_group.py": "check_group.py",
         f"{E}/AGENT_BRIEF.md": "classification-brief.md", f"{E}/audit/BRIEF.md": "audit-brief.md",
         f"{V}/relocate.py": "relocate.py", "./tools/build_master.py": "build_master.py",
         "./tools/finalize.py": "finalize.py"}
for s, d in TOOLS.items():
    cp(s, f"tools/{d}")
open(f"{B}/tools/README.md", "w").write(
    "Build utilities for this derived specification bundle. All paths are bundle-relative; run them from this directory or set the documented environment variables. Historical source inputs not included in the bundle must be supplied explicitly using environment variables; no tool assumes the original author's filesystem layout. The normalized copy does not include the external source archive or every intermediate classification input, so generators depending on those inputs cannot run standalone. Order when source inputs are available: build_v4_catalog.py, build_v4_tla.py, cateq.py, build_table.py, gen_http_tla.py, export_contract.py, build_master.py. These tools are generators, not verification evidence.\n\n"
    "To record current HTTP fault-control evidence, run `TLA2TOOLS=/path/to/tla2tools.jar python3 http/run_controls.py /external/fresh-control-run` from the bundle root. Each control gets an isolated directory containing its exact generated config, TLC log and digest-bound receipt. Keep this output outside the bundle and pass it to `validate_v4.py <bundle_dir> <repo_dir> --http-control-evidence /external/fresh-control-run`. Existing `checks/http/controls/` captures remain historical and are not rewritten or promoted to current evidence. After any generated bundle files change, refresh the complete bundle-relative `SHA256SUMS` before release.\n")

# ------------------------------------------------------------------ 2. lifecycle records
def tlc_numbers(log):
    t = open(log).read()
    m = re.findall(r"([\d,]+) states generated(?: \([^)]*\))?, ([\d,]+) distinct states found(?: \([^)]*\))?, ([\d,]+) states left on queue", t)
    d = re.search(r"depth of the complete state graph search is (\d+)", t)
    g, dist, left = (int(x.replace(",", "")) for x in m[-1]) if m else (0, 0, -1)
    return {"generated": g, "distinct": dist, "left": left, "depth": int(d.group(1)) if d else None, "text": t}


SPEC = {"ScarlettFactory": "Spec", "Three": "ThreeSpec", "Contention": "ContentionSpec", "Four": "FourSpec",
        "Scheduler": "GraphSpec", "Rollout": "LunaRolloutSpec", "Evidence": "EProtocol"}


def cfg_props(cfg):
    t = open(cfg).read()
    out = []
    for key in ("INVARIANTS", "INVARIANT", "PROPERTIES", "PROPERTY"):
        for m in re.finditer(rf"^{key}\s+(.+)$", t, re.M):
            out += m.group(1).split()
    return out


files = {}
positive = []
for name in ["ScarlettFactory", "Three", "Contention", "Scheduler", "Rollout", "Evidence"]:
    log = f"{LC}/{name}.log"
    n = tlc_numbers(log)
    ok = n["left"] == 0 and "Error:" not in n["text"] and "No error has been found" in n["text"]
    assert ok, f"{name} did not pass"
    cp(log, f"checks/lifecycle/{name}.log")
    positive.append({"name": name, "configuration": f"{name}.cfg", "specification": SPEC[name],
                     "log": f"checks/lifecycle/{name}.log", "distinct": n["distinct"], "generated": n["generated"],
                     "depth": n["depth"], "result": "passed", "properties": cfg_props(f"{T}/{name}.cfg")})
cp(f"{LC}/coverage-ScarlettFactory.log", "checks/lifecycle/coverage-ScarlettFactory.log")

controls = []
for cfg in sorted(glob.glob(f"{T}/controls/*.cfg")):
    n = os.path.basename(cfg)[:-4]
    log = f"{LC}/ctl-{n}.log"
    t = open(log).read()
    m = re.search(r"Error: Invariant (\w+) is violated|Error: Temporal properties were violated", t)
    assert m, f"control {n} not detected"
    violated = m.group(1) or "temporal"
    fault = re.search(r'Fault\s*=\s*"([^"]+)"', open(cfg).read())
    cp(log, f"checks/lifecycle/controls/{n}.log")
    controls.append({"configuration": f"controls/{n}.cfg", "log": f"checks/lifecycle/controls/{n}.log",
                     "violated": violated, "fault": fault.group(1) if fault else n, "result": "detected"})
cc = open(f"{LC}/ctl-contradictory-catalog.log").read()
assert re.search(r"Error: Assumption line \d+.* is false", cc)
cp(f"{LC}/ctl-contradictory-catalog.log", "checks/lifecycle/controls/contradictory-catalog.log")
cp(f"{LC}/catalog-equality.log", "checks/lifecycle/catalog-equality.log")
assert "byte identical: True" in open(f"{LC}/catalog-equality.log").read()

sim = open(f"{LC}/Four-simulate.log").read()
assert "Error:" not in sim, "simulation found a violation"
cp(f"{LC}/Four-simulate.log", "checks/lifecycle/Four-simulate.log")
trace = re.search(r"([\d,]+) traces generated \(trace length:.*\)", sim)
generated = re.search(r"The number of states generated: ([\d,]+)", sim)
assert trace and generated, "bounded simulation summary is incomplete"
bounded = {"configuration": "FourSimulate.cfg", "specification": "FourSpec",
           "log": "checks/lifecycle/Four-simulate.log", "properties": cfg_props(f"{T}/FourSimulate.cfg"),
           "generated": int(generated.group(1).replace(",", "")), "traces": int(trace.group(1).replace(",", "")),
           "steps": 200, "result": "no violation in bounded simulation"}

# ------------------------------------------------------------------ 3. HTTP records
def results(mode):
    rows = []
    for line in open(f"{E}/model/{mode}/results.txt"):
        p = line.split(None, 3)
        if p[0] == "DONE":
            continue
        rows.append({"family": int(p[0]), "exit": int(p[1]), "distinct": int(p[2].replace(",", "")) if p[2] != "?" else None,
                     "status": p[3].strip()})
    return rows


con, asb = results("contract"), results("asbuilt")
FAM = yaml.safe_load(open(f"{E}/families.yaml"))["families"]
assert len(con) == len(FAM) == len(asb)
assert all(r["exit"] == 0 and r["status"] == "ok" for r in con), "contract mode failed"
for mode in ("contract", "asbuilt"):
    os.makedirs(f"{B}/checks/http/{mode}", exist_ok=True)
    cp(f"{E}/model/{mode}/results.txt", f"checks/http/{mode}-results.txt")
    for f in glob.glob(f"{E}/model/{mode}/f*.log"):
        cp(f, f"checks/http/{mode}/{os.path.basename(f)}")
contract_rows = yaml.safe_load(open(f"{E}/Endpoint-contract.yaml"))["contract"]
gap_by_family = collections.defaultdict(list)
for c in contract_rows:
    detectable = [g for g in c["gaps"] if "while serving the request" not in g]
    for fam in c["model_families"]:
        if detectable:
            gap_by_family[fam].append({**c, "gaps": detectable})
asb_fail = []
for r in asb:
    if r["status"] != "ok":
        prop = re.sub(r"^Invariant (\w+) is violated$", r"\1", r["status"])
        gaps = gap_by_family.get(r["family"], [])
        assert gaps, f"as-built family {r['family']} fails without a known gap: {r}"
        by_imp = collections.defaultdict(list)
        for g in gaps:
            by_imp[re.search(r"IMP-\d{3}", g["gaps"][0]).group(0)].append(f"{g['method']} {g['path']}")
        cause = "; ".join(f"{k}: " + (", ".join(sorted(v)) if len(v) <= 2 else f"{len(v)} operations")
                          for k, v in sorted(by_imp.items()))
        asb_fail.append({"family": r["family"], "property": prop, "cause": cause})
unexpected_pass = sorted(f for f in gap_by_family if all(r["status"] == "ok" for r in asb if r["family"] == f))

ctl = json.load(open(f"{E}/model_ctl/control_results.json"))
assert all(c["detected"] and c["first_reported"] == c["expected"] for c in ctl)
for c in ctl:
    cp(f"{E}/model_ctl/ctl/{c['fault']}/f{c['family']}.log", f"checks/http/controls/{c['fault']}.log")
conf = collections.Counter(c["classification_confidence"] for c in contract_rows)
table = yaml.safe_load(open(f"{E}/ops_table.yaml"))

audit = []
for f in sorted(glob.glob(f"{E}/audit/out/audit-*.yaml")):
    cp(f, f"checks/http/audit/{os.path.basename(f)}")
    audit += yaml.safe_load(open(f)) or []
audit_json = json.load(open(f"{E}/audit/summary.json")) if os.path.exists(f"{E}/audit/summary.json") else None
if audit_json:
    cp(f"{E}/audit/summary.json", "checks/http/audit/summary.json")

http = {"families": len(FAM), "nodes": len(table["nodes"]), "contract_passed": sum(1 for r in con if r["status"] == "ok"),
        "contract_distinct": sum(r["distinct"] for r in con), "asbuilt_distinct": sum(r["distinct"] or 0 for r in asb),
        "asbuilt_failures": asb_fail, "gap_families_passing_as_built": unexpected_pass,
        "controls": [{"fault": c["fault"], "family": c["family"], "expected": c["expected"]} for c in ctl],
        "controls_detected": len(ctl), "confidence": {k: conf.get(k, 0) for k in ("high", "medium", "low")},
        "audit": audit_json}

# ------------------------------------------------------------------ 4. digests and records
tlc_version = re.search(r"TLC2 Version [^\n]+", open(f"{LC}/ScarlettFactory.log").read()).group(0)
for f in ["ScarlettFactory.tla", "ScarlettHTTP.tla"] + [f"{c}.cfg" for c in LIFECYCLE_CFGS] + \
         [c["configuration"] for c in controls] + ["controls/contradictory-catalog.diff", "http/families.yaml",
                                                    "http/mkcfg.sh", "Scarlett-Factory-Spec.yaml"]:
    pass
simulation_note = (f"Bounded random simulation only: TLC ran {bounded['traces']:,} traces of {bounded['steps']} steps "
                  f"and generated {bounded['generated']:,} states; no distinct-state count or exhaustive state-graph result was reported.")
four = {"specification": bounded["specification"], "configuration": bounded["configuration"],
        "log": bounded["log"], "distinct": None, "generated": bounded["generated"], "depth": None,
        "result": "no violation in bounded simulation", "properties": bounded["properties"],
        "bounded_limits": {"traces": bounded["traces"], "steps": bounded["steps"]},
        "note": simulation_note}
records = {"checker": tlc_version, "jar_sha256": sha_file(JAR), "source_commit": NEW,
           "lifecycle": {"module": "ScarlettFactory.tla", "positive": positive, "controls": controls,
                         "controls_detected": len(controls), "catalog_mutation": {
                             "diff": "controls/contradictory-catalog.diff", "configuration": "ScarlettFactory.cfg",
                             "log": "checks/lifecycle/controls/contradictory-catalog.log",
                             "result": "CatalogOK rejected contradiction"}, "bounded": four},
           "http": http}

# ------------------------------------------------------------------ 5. catalog model_checks and Requirements
cat = yaml.safe_load(open(f"{T}/Scarlett-Factory-Spec.yaml"))


def with_digests(run):
    r = {k: v for k, v in run.items() if k != "name"}
    r["configuration_sha256"] = sha_file(f"{B}/{run['configuration']}")
    r["log_sha256"] = sha_file(f"{B}/{run['log']}")
    return r


model_checks = {
    "module": "ScarlettFactory.tla", "module_sha256": sha_file(f"{B}/ScarlettFactory.tla"),
    "source_commit": NEW, "checker": tlc_version, "jar_sha256": sha_file(JAR),
    "scope": "Finite TLC instances under weak fairness plus bounded random simulation. Views overlap. Synthetic inputs only. Static declarations do not imply runtime coverage.",
    "verified_against_rust": False,
    "runs": [with_digests(r) for r in positive],
    "bounded_runs": [{**{k: v for k, v in bounded.items() if k not in ("traces", "steps")},
                       "bounded_limits": {"traces": bounded["traces"], "steps": bounded["steps"]},
                       "configuration_sha256": sha_file(f"{B}/{bounded['configuration']}"),
                       "log_sha256": sha_file(f"{B}/{bounded['log']}"),
                       "note": simulation_note}],
    "controls": [with_digests(c) for c in controls],
    "catalog_mutation": {"diff": "controls/contradictory-catalog.diff",
                         "diff_sha256": sha_file(f"{B}/controls/contradictory-catalog.diff"),
                         "mutant_sha256": sha_file("/tmp/ccat2/ScarlettFactory.tla"),
                         "configuration": "ScarlettFactory.cfg", "configuration_sha256": sha_file(f"{B}/ScarlettFactory.cfg"),
                         "log": "checks/lifecycle/controls/contradictory-catalog.log",
                         "log_sha256": sha_file(f"{B}/checks/lifecycle/controls/contradictory-catalog.log"),
                         "result": "CatalogOK rejected contradiction"},
    "http": {"module": "ScarlettHTTP.tla", "module_sha256": sha_file(f"{B}/ScarlettHTTP.tla"),
             "families": http["families"], "contract_passed": http["contract_passed"],
             "contract_distinct": http["contract_distinct"], "asbuilt_passed": sum(r["status"] == "ok" for r in asb),
             "asbuilt_distinct": http["asbuilt_distinct"], "asbuilt_failed_families": [f["family"] for f in asb_fail],
             "controls_detected": http["controls_detected"], "results": "checks/http/contract-results.txt",
             "results_sha256": sha_file(f"{B}/checks/http/contract-results.txt"),
             "asbuilt_results": "checks/http/asbuilt-results.txt",
             "asbuilt_results_sha256": sha_file(f"{B}/checks/http/asbuilt-results.txt")},
}
cat["model_checks"] = model_checks
yaml.Dumper.ignore_aliases = lambda *a: True
with open(f"{B}/Scarlett-Factory-Spec.yaml", "w") as fh:
    yaml.dump(cat, fh, sort_keys=False, width=120, allow_unicode=True)
req = {"format_version": "4.0", "product": cat["product"], "baseline": NEW, "scope": cat["scope"],
       "requirements": cat["requirements"], "targets": cat["targets"], "acceptance_cases": cat["acceptance_cases"],
       "milestones": cat["milestones"], "model_checks": model_checks}
with open(f"{B}/Requirements.yaml", "w") as fh:
    yaml.dump(req, fh, sort_keys=False, width=120, allow_unicode=True)

# schema derived from the v3 schema, regenerated from v4 data
s = yaml.safe_load(open(f"{V3}/Requirements.schema.yaml"))
s["title"] = "Scarlett v4 obligations and model evidence"
P = s["properties"]
P["format_version"] = {"const": "4.0"}
P["baseline"] = {"const": NEW}
rids = list(cat["requirements"])
props = sorted({p for r in cat["requirements"].values() for p in r["model_properties"]})
tmpl = copy.deepcopy(P["requirements"]["properties"]["LLM-001"])
tmpl["properties"]["depends_on"]["items"]["enum"] = rids
tmpl["properties"]["model_properties"]["items"]["enum"] = props
P["requirements"] = {"type": "object", "required": rids, "additionalProperties": False,
                     "properties": {r: copy.deepcopy(tmpl) for r in rids}}
for cid, cv in cat["acceptance_cases"].items():
    P["acceptance_cases"]["properties"][cid]["properties"]["expected"] = {"const": cv["expected"]}
    P["acceptance_cases"]["properties"][cid]["properties"]["reasons"] = {"const": cv["reasons"]}
mc = P["model_checks"]
mc["required"] = mc["required"] + ["bounded_runs", "http"]
mc["properties"]["source_commit"] = {"const": NEW}
mc["properties"]["runs"]["minItems"] = 6
br = copy.deepcopy(mc["properties"]["runs"])
br["minItems"] = 1
br["items"]["properties"]["result"] = {"const": "no violation in bounded simulation"}
br["items"]["properties"]["depth"] = {"type": ["integer", "null"], "minimum": 0}
br["items"]["properties"]["note"] = {"type": "string", "minLength": 1}
br["items"]["required"] = br["items"]["required"] + ["note"]
mc["properties"]["bounded_runs"] = br
mc["properties"]["http"] = copy.deepcopy(P["model_checks"]["properties"]["http"])
with open(f"{B}/Requirements.schema.yaml", "w") as fh:
    yaml.dump(s, fh, sort_keys=False, width=120, allow_unicode=True)
import jsonschema  # noqa: E402
errs = list(jsonschema.Draft202012Validator(s).iter_errors(req))
assert not errs, [e.message for e in errs[:5]]

# ------------------------------------------------------------------ 6. run records, master document
for f in ["ScarlettFactory.tla", "ScarlettHTTP.tla", "Requirements.yaml", "Scarlett-Factory-Spec.yaml",
          "Endpoint-contract.yaml", "http/families.yaml"] + [f"{c}.cfg" for c in LIFECYCLE_CFGS]:
    files[f] = sha_file(f"{B}/{f}")
records["files"] = files
print(subprocess.run(["python3", "./tools/build_master.py"], capture_output=True, text=True, check=True).stdout)
files["ScarlettFactory.md"] = sha_file(f"{B}/ScarlettFactory.md")
print("records written", {k: v for k, v in http.items() if k in ("families", "contract_passed", "contract_distinct")},
      "asbuilt failures", len(asb_fail), "unexpected passes", unexpected_pass, "simulation", bounded["result"])

# ------------------------------------------------------------------ 7. verification report, OpenAPI log
oa = subprocess.run(["openapi-spec-validator", f"{B}/Scarlett-HTTP.openapi.yaml"], capture_output=True, text=True)
open(f"{B}/checks/openapi.log", "w").write(
    "openapi-spec-validator 0.9.0\n" + oa.stdout.replace(B + "/", "") + oa.stderr)
assert oa.returncode == 0
cp(f"{E}/ddl/ddl-operations.yaml", "checks/http/ddl-operations.yaml")
for f in ("wire.csv", "repeat.csv"):
    cp(f"{V3}/checks/{f}", f"checks/historical/{f}")
cp(f"{E}/corrections.yaml", "http/corrections.yaml")
for f in sorted(glob.glob(f"{E}/idem/out/*.yaml")):
    cp(f, f"checks/http/duplicate-handling/{os.path.basename(f)}")
for f in sorted(glob.glob(f"{E}/ddl/out/*.yaml")):
    cp(f, f"checks/http/schema-ddl/{os.path.basename(f)}")
cp(f"{E}/idem/BRIEF.md", "tools/duplicate-handling-brief.md")
cp(f"{E}/ddl/BRIEF.md", "tools/schema-ddl-brief.md")

GH = "historical-source://external-archive"
L = records["lifecycle"]
v = []
a = v.append
a("# Scarlett v4 verification report\n")
a(f"**The supplied historical model results are reported below; no checks ran during normalization. The Rust does not yet meet the contract.** This package describes "
  f"[source revision 42db5275]({GH}/tree/{NEW}). Start with [ScarlettFactory.md](ScarlettFactory.md): it is the "
  "complete specification, with the implementation status, every HTTP operation and both TLA+ modules inside it. "
  "All paths are relative to the extracted folder.\n")
a("## Lifecycle model\n")
a("| Configuration | Specification | States generated | Distinct states | Depth |\n|---|---|---:|---:|---:|")
for r in L["positive"]:
    a(f"| [{r['configuration']}]({r['log']}) | {r['specification']} | {r['generated']:,} | {r['distinct']:,} | {r['depth']} |")
fr = L["bounded"]
a(f"| [FourSimulate.cfg]({fr['log']}) | FourSpec bounded simulation | {fr['generated']:,} | not reported | not exhaustive |\\n")
a(f"The six exhaustive runs above ended with an empty queue and no error. The four-worker run is bounded random simulation: {fr['note'][0].lower() + fr['note'][1:]} "
  f"The supplied capture reports {L['controls_detected']} weakened lifecycle configurations failing with the specified property "
  "([logs](checks/lifecycle/controls/)); these outcomes are historical and were not rerun during normalization. The [contradictory catalog edit](controls/contradictory-catalog.diff) was "
  "rejected by `ASSUME CatalogOK`. The [catalog equality check](checks/lifecycle/catalog-equality.log) proves the "
  "catalog block in ScarlettFactory.tla equals Scarlett-Factory-Spec.yaml. "
  "[Action coverage](checks/lifecycle/coverage-ScarlettFactory.log) shows every action firing.\n")
a("## HTTP model\n")
a(f"- **Contract mode:** {http['contract_passed']} of {http['families']} families pass, "
  f"{http['contract_distinct']:,} distinct states ([results](checks/http/contract-results.txt)).")
a(f"- **As-built mode:** {len(asb_fail)} families fail, each on an operation with a recorded gap "
  "([results](checks/http/asbuilt-results.txt)).")
a(f"- **Historical fault-control logs:** {http['controls_detected']} supplied logs report property failures but lack invocation configs; they remain incomplete historical observations, not verified mutation-test coverage. Current control coverage requires a fresh external root created by `http/run_controls.py` and passed to `validate_v4.py --http-control-evidence`.")
a(f"- **Classification checks:** a {http['audit']['sample']['operations']}-operation independent audit, a full "
  f"duplicate-handling sweep of {http['audit']['duplicate_handling']['operations']} operations and a schema-DDL "
  f"sweep of all {http['audit']['schema_ddl']['files_swept']} DDL files ([audit](checks/http/audit/), "
  "[duplicates](checks/http/duplicate-handling/), [DDL](checks/http/schema-ddl/)).\n")
a("## Documents\n")
a("- [OpenAPI contract](Scarlett-HTTP.openapi.yaml) covers 562 live operations; the retired `GET /web/jira/status` "
  "is excluded. The cleaned v4 contract contains 563 operations (562 live and one retired) across 460 path "
  "keys. The retired operation is preserved for historical compatibility; source pointers were relocated to 42db5275.")
a("- [validate_v4.py](validate_v4.py) checks the implementation status against its schema, resolves cited test symbols and files at 42db5275 (citation existence only, not behavioral coverage), checks all 563 unique operation contracts against the OpenAPI document and HTTP model, verifies historical result evidence against shipped artifacts, and validates current HTTP controls only from an explicit fresh external evidence root. Fresh receipts bind exact TLC and mkcfg commands, generated configs, logs, model/control/runner/validator digests and expected failures; historical HTTP captures remain historical and are never backfilled. The complete SHA256SUMS manifest checks package integrity, not provenance or authenticity. It also checks that ScarlettFactory.md embeds the shipped TLA+ verbatim. Refresh the complete bundle-relative SHA256SUMS after regenerating any files.")
a("The supplied historical Requirements model-check records carry digests for their configuration and log artifacts; "
  "the validator checks those records against the shipped files. Historical HTTP controls have no preserved invocation configs and remain historical only; current control coverage requires a complete fresh evidence root created by http/run_controls.py and supplied with `--http-control-evidence`. The runner also binds the TLC JAR digest and both current harness scripts.\n")
a("## What this does not show\n")
a("The models are finite. ScarlettFactory checks fixed numbers of jobs, retries and budgets; ScarlettHTTP checks one "
  "resource family at a time with at most two instances per kind. Neither model executes Rust. The HTTP "
  "classification comes from reading handlers, and the audit found field-level disagreements in about a quarter of "
  "sampled operations, mostly effect lists and conditions; those are recorded per operation. Passing models establish "
  "that the contract is consistent and free of state bugs within those bounds. Conformance of the Rust must come from "
  "the tests the specification requires.\n")
open(f"{B}/Verification.md", "w").write("\n".join(v))
print("verification report written")

manifest_paths = []
for root, dirs, files_in_dir in os.walk(B):
    dirs[:] = [name for name in dirs if name != ".git"]
    for name in files_in_dir:
        path = os.path.join(root, name)
        if os.path.relpath(path, B) != "SHA256SUMS" and os.path.isfile(path):
            manifest_paths.append(os.path.relpath(path, B))
with open(f"{B}/SHA256SUMS", "w", encoding="utf-8") as manifest:
    for path in sorted(manifest_paths):
        manifest.write(f"{sha_file(f'{B}/{path}')}  {path}\n")
print(f"SHA256SUMS refreshed for {len(manifest_paths)} bundle files")
