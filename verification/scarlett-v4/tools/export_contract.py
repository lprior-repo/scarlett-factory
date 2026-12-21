"""Export the per-operation HTTP contract (YAML) and its Markdown appendix."""
import collections
import json
from pathlib import Path
import runpy

import yaml

ROOT = Path(__file__).resolve().parent.parent
HTTP = ROOT / "http"
T = json.load(open(HTTP / "ops_table.json"))
ops, parent, findings = T["ops"], T["parent"], T["findings"]
NEW = "42db5275b5b7662dad856f82d5b56b9e70ce7832"
GH = f"historical-source://external-archive/blob/{NEW}/"
natural_nodes = {o["node"] for o in ops if o["creates"] and o["idem"] == "natural_key" and o["node"] != "/"}
mixed = set(findings.get("mixed_create_dedupe", []))
pub_mut = set(findings["public_mutation"])
no_cascade = set(findings["delete_without_cascade"])

policy = runpy.run_path(str(HTTP / "run_controls.py"))
operation_ids, model_members = policy["model_membership"](ROOT / "ScarlettHTTP.tla", HTTP / "families.json")
if set(operation_ids) != {o["id"] for o in ops}:
    raise ValueError("operation IDs differ between the model and the contract source")
fam_of = {
    operation_id: [family for family, members in model_members.items() if index in members]
    for operation_id, index in operation_ids.items()
}
if not all(fam_of.values()):
    raise ValueError("all contract operations must belong to a modeled family")


def properties(o):
    p = ["HRefusalHasNoEffect", "HEveryOperationServes"]
    if o["mutates"]:
        p.append("HMutationsGated")
    if o["avail"] != "always":
        p.append("HUnavailableHasNoEffect")
    if o["kind"] in ("read", "list"):
        p.append("HReadsPure")
    if o["idem"] == "request_id" and o["mutates"]:
        p.append("HRequestIdOnce")
    if o["creates"] or o["deletes"]:
        p.append("HNoOrphans")
    if o["creates"] and o["node"] in natural_nodes:
        p.append("HNaturalKeyUnique")
    if o["external"]:
        p += ["HExternalAtMostOnce", "HExternalResolves"]
    if o["stream"]:
        p.append("HStreamsBounded")
    return p


def gaps(o):
    g = []
    if o["id"] in pub_mut:
        g.append("Mutates through a public route that skips the local-caller and origin check. Put it behind the gate (IMP-011).")
    if o["built_ddl"] and not o["mutates"]:
        g.append("Runs schema DDL (CREATE TABLE or INDEX IF NOT EXISTS) while serving a read" +
                 (" on a public route" if o["gate"] == "public" else "") +
                 ". Move it to startup migrations so the read is pure (IMP-012).")
    elif o["built_ddl"]:
        g.append("Runs schema DDL while serving the request. Move it to startup migrations (IMP-012).")
    if o["idem"] == "request_id" and o["built_idem"] != "request_id":
        g.append("Replays a repeated request key only while the earlier effect is still active; afterwards the same "
                 "key takes effect again. Keep the key's result durably (IMP-015).")
    if o["id"] in no_cascade:
        g.append("Deletes a resource while dependent records (pending OAuth flows) survive. Cancel them in the same transaction or reject the delete (IMP-013).")
    if o["creates"] and o["node"] in mixed and o["idem"] != "natural_key":
        g.append("Creates a resource that other endpoints deduplicate by natural key. Enforce the same key (upsert or 409).")
    if o["avail"] == "retired":
        pass  # retired in 1f953cc9 and no longer routed: matches the contract
    return g


# Notes the router gate in code contradicts: the classifier read the handler, not the gate.
NOTE_FIX = {
    "get_well_known_oauth_protected_resource":
        "Returns 404 unless protection is configured. The router still applies the local-caller gate to this path.",
}
import glob as _g
AUDIT = {}
for _f in sorted(_g.glob(str(ROOT / "checks/http/audit/audit-*.yaml"))):
    for _x in yaml.safe_load(open(_f)) or []:
        AUDIT[_x["id"]] = {"verdict": _x["verdict"], "issues": [
            {"field": i["field"], "finding": str(i["actual"]), "evidence": str(i.get("evidence", ""))}
            for i in (_x.get("field_issues") or [])], "note": _x.get("note")}
CORRECTIONS = HTTP / "corrections.json"
for _id, _c in json.load(open(CORRECTIONS)).items() if CORRECTIONS.exists() else []:
    AUDIT.setdefault(_id, {"verdict": "corrected", "issues": [], "note": None})
    AUDIT[_id]["corrected"] = {k: v for k, v in _c.items() if k != "why"}
    AUDIT[_id]["why"] = _c.get("why")
contract = []
for o in ops:
    if o["id"] in NOTE_FIX:
        o["notes"] = NOTE_FIX[o["id"]]
    contract.append({
        "id": o["id"], "method": o["method"], "path": o["path"], "kind": o["kind"], "resource": o["label"],
        "node": o["node"], "parent_node": parent.get(o["node"], "/") if o["node"] != "/" else "/",
        "gate": {"as_built": o["gate"], "contract": o["contract_gate"]}, "handler_scope": o["handler_scope"],
        "mutates": o["mutates"], "idempotency": ("natural_key" if (o["creates"] and o["node"] in natural_nodes) else o["idem"]),
        "effects": o["effects"], "availability": o["avail"], "stream": o["stream"],
        "errors": o["errors"], "preconditions": o["pre"], "postconditions": o["post"],
        "handler": o["handler"], "classification_confidence": o["confidence"], "notes": o["notes"],
        "model_properties": properties(o), "model_families": fam_of[o["id"]], "gaps": gaps(o),
        "as_built_schema_ddl": o["built_ddl"], "audit": AUDIT.get(o["id"]),
    })
yaml.Dumper.ignore_aliases = lambda *a: True
live_operations = sum(c["availability"] != "retired" for c in contract)
with open(HTTP / "Endpoint-contract.yaml", "w") as fh:
    yaml.dump({"format_version": "4.0", "implementation_baseline": NEW,
               "operations": len(contract), "live_openapi_operations": live_operations,
               "retired_operations": len(contract) - live_operations,
               "source": "Handler classification of every live OpenAPI operation, corrected with the router gate from code; the cleaned contract also retains retired operations excluded from OpenAPI.",
               "contract": contract}, fh, sort_keys=False, width=120, allow_unicode=True)

# ---------------------------------------------------------------- Markdown appendix
def area(path):
    seg = [s for s in path.split("/") if s]
    if not seg:
        return "/"
    if seg[0] in ("api", "web") and len(seg) > 1:
        if seg[0] == "web" and seg[1] == "factory" and len(seg) > 2:
            return f"/web/factory/{seg[2]}"
        return f"/{seg[0]}/{seg[1]}"
    return "/" + seg[0]


groups = collections.OrderedDict()
for c in sorted(contract, key=lambda c: (area(c["path"]), c["path"], c["method"])):
    groups.setdefault(area(c["path"]), []).append(c)
md = []
w = md.append
w("## Every HTTP operation\n")
w(f"**Appendix C · Operation contracts.** One entry per cleaned contract operation, {len(contract)} in all "
  f"({live_operations} live OpenAPI operations and {len(contract) - live_operations} retired operation excluded from OpenAPI), grouped by path area. "
  "Each entry states what the operation must do. The model properties are the ScarlettHTTP invariants that check it, "
  "and the families are the model configurations that include it. A gap is a place where the handler at 42db5275 "
  "differs from the contract. The same data is in [Endpoint-contract.yaml](Endpoint-contract.yaml).\n")
w("Gate `local` means the router admits only a loopback Host with a loopback or absent Origin. Gate `public` means no "
  "caller check. Handler scope is the additional check inside the handler. Availability `config_required` means the "
  "handler refuses until a setting exists.\n")
w("| Area | Operations | With gaps |\n|---|---:|---:|")
for a, cs in groups.items():
    w(f"| `{a}` | {len(cs)} | {sum(1 for c in cs if c['gaps'])} |")
w("")
for a, cs in groups.items():
    w(f"### `{a}`\n")
    for c in cs:
        h = c["handler"]
        hl = f"[`{h}`]({GH}{h.split(':')[0]}#L{h.split(':')[1]})" if h else "none (retired)"
        w(f"#### `{c['method']} {c['path']}`\n")
        w(f"- **Operation** `{c['id']}` · {c['kind']} of `{c['resource']}` · node `{c['node']}` under `{c['parent_node']}`")
        gate = c["gate"]["contract"] if c["gate"]["contract"] == c["gate"]["as_built"] else f"{c['gate']['as_built']} → {c['gate']['contract']}"
        w(f"- **Access** gate {gate} · handler scope {c['handler_scope']} · availability {c['availability']}"
          + (" · streaming" if c["stream"] else ""))
        w(f"- **Effect** {'mutates' if c['mutates'] else 'read-only'} · idempotency {c['idempotency']} · "
          f"effects {', '.join(c['effects'])}" + (f" · errors {', '.join(map(str, c['errors']))}" if c["errors"] else ""))
        w(f"- **Requires** {'; '.join(c['preconditions'])}")
        w(f"- **Ensures** {'; '.join(c['postconditions'])}")
        w(f"- **Checked by** {', '.join(c['model_properties'])} in families {', '.join(map(str, c['model_families']))}")
        w(f"- **Handler** {hl} ({c['classification_confidence']} confidence)" + (f" · {c['notes']}" if c["notes"] else ""))
        for g in c["gaps"]:
            w(f"- **Gap** {g}")
        w("")
open(HTTP / "appendix_operations.md", "w").write("\n".join(md))
print("operations", len(contract), "with gaps", sum(1 for c in contract if c["gaps"]), "areas", len(groups),
      "lines", len(md))
print("gap kinds", collections.Counter(g.split('.')[0] for c in contract for g in c["gaps"]))
