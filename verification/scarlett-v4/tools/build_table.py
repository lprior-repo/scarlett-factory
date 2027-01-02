"""Build the effective HTTP operation table used by the TLA+ endpoint model.

Inputs: classification.yaml (source classification; the cleaned v4 contract contains 563 operations).
Output: ops_table.yaml with, per operation, the resource node derived from the path,
the router gate taken from the code, contract adjustments, and per-node structure.

Resource nodes come from path structure, not names: parameters become {} and a node is
the path of an addressable resource (ending in {}) or a singleton sub-resource (a literal
path that has PUT, PATCH or DELETE). Parents are the nearest ancestor node.
"""
import collections
import os
import re
from pathlib import Path
import yaml

E = yaml.safe_load(open(os.environ.get("SCARLETT_CLASSIFICATION_YAML", str(Path(__file__).resolve().parent.parent / "http/classification.yaml"))))
# Cleaned v4 contract: only operations in Scarlett-HTTP.openapi.yaml, plus the
# single retired operation GET /web/jira/status. classification.yaml may carry
# uncleaned handler rows that are not part of the cleaned contract.
_openapi = yaml.safe_load(open(Path(__file__).resolve().parent.parent / "Scarlett-HTTP.openapi.yaml"))
_openapi_ops = {(m.upper(), p) for p, item in _openapi["paths"].items() for m in item
                if m in ("get", "post", "put", "patch", "delete", "options", "head")}
E = [e for e in E if (e["method"], e["path"]) in _openapi_ops or (e["method"], e["path"]) == ("GET", "/web/jira/status")]
# Corrections from the independent audits (audit/, idem/) and the schema-DDL sweep (ddl/).
HTTP = Path(__file__).resolve().parent.parent / "http"
CORRECTIONS = Path(os.environ.get("SCARLETT_CORRECTIONS_YAML", HTTP / "corrections.yaml"))
DDL_OPS = Path(os.environ.get("SCARLETT_DDL_OPS_YAML", HTTP.parent / "checks/http/ddl-operations.yaml"))
CORR = yaml.safe_load(open(CORRECTIONS)) if CORRECTIONS.exists() else {}
BUILT_DDL = set((yaml.safe_load(open(DDL_OPS)) or {}).get("operations", {})) if DDL_OPS.exists() else set()
for e in E:
    for k, v in CORR.get(e["id"], {}).items():
        if k != "why":
            e[k] = v


def norm(path):
    return re.sub(r"\{[^}]+\}", "{}", path)


# ---------------------------------------------------------------- router gate (from code)
API_PUBLIC = {
    ("GET", "/api"), ("GET", "/api/auth/capabilities"), ("GET", "/api/auth/me"),
    ("GET", "/api/auth/sso/login"), ("GET", "/api/auth/sso/callback"),
    ("POST", "/api/auth/logout"), ("POST", "/api/auth/refresh"),
    ("POST", "/api/auth/credentials/sign-in"), ("POST", "/api/auth/credentials/sign-up"),
}
# auth_mode() in crates/scarlett-server/src/api/identity/request-gate.rs returns None
# (public: no local-caller gate) only for the unconditional paths below and for the
# method-restricted paths in NATIVE_PUBLIC_METHODS. Every other native path, and every
# method not listed for a restricted path, gets Some(_) and must pass the local gate.
# Note: /web/channel-accounts DELETE is unconditional-None in auth_mode, so it is
# public even though it mutates; /web/factory/skills is SkillCatalog (gated).
NATIVE_PUBLIC_PATHS = {
    "/health", "/ready", "/web/config/features", "/web/config/providers", "/web/config/models",
    "/web/github/status", "/web/linear/status", "/web/channel-accounts",
}
NATIVE_PUBLIC_METHODS = {
    # custom-providers: Standard for all methods on the collection; DELETE on {id} only.
    "/web/config/custom-providers/{}": {"GET", "HEAD", "PUT", "PATCH", "POST"},
    # default-model / model-packs: PUT only is Standard; other methods are None.
    "/web/config/default-model": {"GET", "HEAD", "DELETE", "PATCH", "POST"},
    "/web/config/model-packs": {"GET", "HEAD", "DELETE", "PATCH", "POST"},
    # projects/{id}/skills: POST only is Standard; skills/{name}: PUT/DELETE only.
    "/web/factory/projects/{}/skills": {"GET", "HEAD", "DELETE", "PUT", "PATCH"},
    "/web/factory/projects/{}/skills/{}": {"GET", "HEAD", "POST", "PATCH"},
}
# Contract: these may be reached without the local-caller gate. Everything else that
# mutates must pass the gate (loopback host plus loopback or absent Origin).
BOOTSTRAP = {
    ("POST", "/api/auth/logout"), ("POST", "/api/auth/refresh"),
    ("POST", "/api/auth/credentials/sign-in"), ("POST", "/api/auth/credentials/sign-up"),
}


def gate(method, path):
    n = norm(path)
    if n == "/api" or n.startswith("/api/"):
        if (method, n) in API_PUBLIC:
            return "public"
        if re.fullmatch(r"/api/agent-controllers/\{\}/channels/slack/webhook", n):
            return "signature"
        return "local"
    if n in NATIVE_PUBLIC_PATHS:
        return "public"
    if method in NATIVE_PUBLIC_METHODS.get(n, ()):
        return "public"
    if n == "/web/user-sessions/{}" and method not in ("GET", "HEAD", "DELETE"):
        return "public"
    if n in ("/web/github/webhook", "/web/gitlab/webhook"):
        return "local"  # behind the gate; the handler also verifies the signature
    return "local"


# ---------------------------------------------------------------- resource nodes
by_path = collections.defaultdict(set)
for e in E:
    by_path[norm(e["path"])].add(e["method"])


def is_collection(p):
    return (p + "/{}") in by_path


def is_singleton(p):
    if p.split("/")[-1] == "{}" or p.split("/")[-1] == "purge":
        return False
    methods = by_path.get(p, set()) & {"PUT", "PATCH", "DELETE"}
    if is_collection(p):  # DELETE on a collection is a bulk delete of its members
        methods -= {"DELETE"}
    # A literal sub-path is a resource of its own only if it can be deleted; otherwise it
    # is a facet of its parent (title, review-status, permissions) and updates the parent.
    return "DELETE" in methods


def node_of(e):
    p = norm(e["path"])
    segs = p.split("/")
    if segs[-1] == "clone":  # clone makes another member of the collection it names
        return "/".join(segs[:-1]) + ("" if segs[-2] == "{}" else "/{}")
    if segs[-1] == "purge" and e["method"] == "DELETE":  # hard delete of the resource itself
        return "/".join(segs[:-1])
    if e["method"] == "DELETE" and segs[-1] != "{}" and is_collection(p):  # bulk delete of members
        return p + "/{}"
    if segs[-1] == "{}" or is_singleton(p):
        return p
    if e["kind"] in ("create", "list"):
        return p + "/{}"
    # an action, read facet or stream: act on the nearest addressable ancestor
    for i in range(len(segs) - 1, 0, -1):
        q = "/".join(segs[:i])
        if q.endswith("{}") or is_singleton(q):
            return q
    return "/"


for e in E:
    e["node"] = node_of(e)
nodes = sorted({e["node"] for e in E} - {"/"})


def ancestors(n):
    segs = n.split("/")
    out = []
    for i in range(len(segs) - 1, 0, -1):
        q = "/".join(segs[:i])
        if q in node_set:
            out.append(q)
    return out


node_set = set(nodes)
parent = {n: (ancestors(n)[0] if ancestors(n) else "/") for n in nodes}
creators = collections.defaultdict(list)
for e in E:
    if e["node"] != "/" and e["kind"] == "create":
        creators[e["node"]].append(e["id"])
static = sorted(n for n in nodes if not creators[n])
# Views hold no state of their own: every operation on them is read-only.
views = sorted(n for n in nodes if all(not e["mutates"] for e in E if e["node"] == n))
# Archival records outlive a soft delete of their parent (dataset item history and versions,
# kept by design since f84e2533). Purge is the hard delete that removes them.
archival = sorted(n for n in nodes if n in ("/api/datasets/{}/items/{}/history/{}", "/api/datasets/{}/items/{}/versions/{}"))

# Implicit parents: every intermediate node must exist in the node set.
children = collections.defaultdict(list)
for n in nodes:
    children[parent[n]].append(n)


def descendants(n):
    out, stack = [], list(children.get(n, []))
    while stack:
        x = stack.pop()
        out.append(x)
        stack += children.get(x, [])
    return sorted(out)


# ---------------------------------------------------------------- per-operation table
ops = []
for i, e in enumerate(sorted(E, key=lambda x: (x["path"], x["method"])), 1):
    g = gate(e["method"], e["path"])
    mutating = bool(e["mutates"])
    external = any(x in e["effects"] for x in ("external_git", "external_provider", "external_http")) \
        or e["kind"] == "external_effect"
    # A new instance comes only from a collection create or an explicit clone. Other
    # actions that write records (runs, messages, sessions) update the resource they act on.
    creates = e["kind"] == "create" or (e["kind"] == "action" and e["path"].endswith("/clone"))
    deletes = e["kind"] == "delete" or e["method"] == "DELETE"
    updates = not creates and not deletes and bool(e["mutates"])
    contract_gate = g
    if mutating and g == "public" and (e["method"], norm(e["path"])) not in BOOTSTRAP:
        contract_gate = "local"
    ops.append({
        "idx": i, "id": e["id"], "method": e["method"], "path": e["path"], "label": e["resource"],
        "node": e["node"], "kind": e["kind"], "mutates": mutating, "gate": g, "contract_gate": contract_gate,
        "handler_scope": e["scope"], "idem": e["idempotency"], "effects": e["effects"],
        "creates": creates, "deletes": deletes, "updates": updates, "external": external,
        "enqueue": "enqueue" in e["effects"], "stream": e["stream"] != "none" or e["kind"] == "stream",
        "avail": e["availability"], "cascade_declared": e["cascade"], "errors": e["errors"],
        "pre": e["preconditions"], "post": e["postconditions"], "handler": e["handler"],
        "confidence": e["confidence"], "notes": e["notes"], "built_ddl": e["id"] in BUILT_DDL, "built_idem": e.get("built_idempotency", e["idempotency"]),
        "corrected": sorted(k for k in CORR.get(e["id"], {}) if k != "why"),
    })
    if "handler_revision" in e:
        ops[-1]["handler_revision"] = e["handler_revision"]

# ---------------------------------------------------------------- consistency findings
findings = collections.defaultdict(list)
for o in ops:
    o["purge"] = o["path"].endswith("/purge") and o["method"] == "DELETE"
for o in ops:
    if o["mutates"] and o["gate"] == "public" and o["contract_gate"] != "public":
        findings["public_mutation"].append(o["id"])
    if o["built_ddl"]:
        findings["schema_write_in_read" if not o["mutates"] else "schema_write_in_handler"].append(o["id"])
    stateful_desc = [d for d in descendants(o["node"]) if d not in views and d not in archival]
    if o["deletes"] and o["node"] != "/" and stateful_desc and not o["purge"]:
        declared = {c for c in o["cascade_declared"]}
        if "cascade_delete" not in o["effects"] and not declared:
            findings["delete_without_cascade"].append(o["id"])

for o in ops:
    o["purge"] = o["path"].endswith("/purge") and o["method"] == "DELETE"
yaml.safe_dump({"ops": ops, "nodes": nodes, "parent": parent, "static": static, "views": views, "archival": archival,
                "children": dict(children), "findings": dict(findings)},
               open(HTTP / "ops_table.yaml", "w"), sort_keys=False, indent=1, allow_unicode=True)
leaves = [n for n in nodes if not children.get(n)]
depth = collections.Counter(len(ancestors(n)) for n in nodes)
print("ops", len(ops), "nodes", len(nodes), "static", len(static), "leaves", len(leaves), "depth", dict(depth))
print("ops on root node", sum(1 for o in ops if o["node"] == "/"))
print("gate", dict(collections.Counter(o["gate"] for o in ops)), "contract", dict(collections.Counter(o["contract_gate"] for o in ops)))
for k, v in findings.items():
    print(k, len(v))
fam_ops = collections.Counter()
for n in leaves:
    chain = set([n] + ancestors(n))
    fam_ops[n] = sum(1 for o in ops if o["node"] in chain)
print("largest families by ops", fam_ops.most_common(5))
