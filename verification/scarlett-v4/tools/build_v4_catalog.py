"""Produce the v4 catalog (Scarlett-Factory-Spec.yaml) from the v3 catalog.

Every change is explicit below. Unchanged parts of v3 are carried forward verbatim.
"""
import copy
import json
import os
import subprocess
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
V3 = os.environ.get("SCARLETT_V3_CATALOG", str(ROOT / "Scarlett-Factory-Spec.yaml"))
OUT = os.environ.get("SCARLETT_CATALOG_OUT", str(ROOT / "Scarlett-Factory-Spec.yaml"))
REPO = os.environ.get("SCARLETT_SOURCE_ARCHIVE")
NEW = "42db5275b5b7662dad856f82d5b56b9e70ce7832"
GH = "historical-source://external-archive"


class CatalogLoader(yaml.SafeLoader):
    pass


CatalogLoader.add_constructor("tag:yaml.org,2002:float", lambda loader, node: str(node.value))

d = yaml.load(open(V3), Loader=CatalogLoader)
v = copy.deepcopy(d)

v["format_version"] = "4.0"
v["baseline"] = NEW
v["scope"] = ("Proposed contracts at implementation baseline 42db5275. Stage and dependency assignments are planning "
              "decisions. Model properties cover abstractions only. Acceptance case links identify relevant trials, "
              "not passing tests.")

# ---------------------------------------------------------------- requirements
v["requirements"]["API-001"] = {
    "stage": "M4",
    "rule": ("Every HTTP operation meets the contract for its kind. Reads change nothing. Refused or unavailable "
             "calls change nothing. A mutating call passes the local-caller gate unless it is auth bootstrap. "
             "A request ID takes effect once. A natural key stays unique. A delete removes every descendant. "
             "An external effect is recorded before it is sent and reconciled before any resend. Streams stay bounded."),
    "depends_on": ["SCH-001", "PUB-001"],
    "acceptance": ["A01", "A16", "A17", "A18"],
    "model_properties": ["HReadsPure", "HRefusalHasNoEffect", "HUnavailableHasNoEffect", "HRequestIdOnce",
                         "HNaturalKeyUnique", "HNoOrphans", "HExternalAtMostOnce", "HExternalResolves",
                         "HStreamsBounded", "HEveryOperationServes"],
    "section": "endpoints",
}

# ---------------------------------------------------------------- acceptance
v["acceptance_cases"]["A15"] = {
    "stimulus": "Two or more verified candidates race on the same target.",
    "expected": ("One wins each expected-head update. Every loser is re-based and reverified, or ends with "
                 "generation-exhausted or budget-exhausted when its funded retries run out."),
    "reasons": ["accepted", "generation-exhausted", "budget-exhausted"],
}

s = v["sections"]

# ---------------------------------------------------------------- baseline
if not REPO:
    raise RuntimeError("SCARLETT_SOURCE_ARCHIVE must name the preserved upstream git archive")
tracked = int(subprocess.run(["git", "-C", REPO, "ls-tree", "-r", "--name-only", NEW], capture_output=True,
                             text=True, check=True).stdout.count("\n"))
files = subprocess.run(["git", "-C", REPO, "ls-tree", "-r", "--name-only", NEW], capture_output=True,
                       text=True, check=True).stdout.split()
rust_files = sum(1 for f in files if f.endswith(".rs"))
manifests = sorted(f for f in files if f.endswith("Cargo.toml"))
# Two retired worker crates are counted but not listed.
listed = [f for f in manifests if not f.endswith(("-feeder-rs/Cargo.toml", "-merge-rs/Cargo.toml"))]
s["baseline"]["notes"] = [
    (f"Present. The implementation baseline is [Scarlett Factory upstream archive at 42db5275]({GH}/tree/{NEW}). "
     f"The repository holds {tracked:,} tracked files, including {rust_files:,} Rust files and {len(manifests)} Cargo "
     "manifests. One Cargo workspace with four members owns the application: scarlett-core holds deterministic "
     "decisions, scarlett-runtime holds adapters and workers, scarlett-server serves HTTP and scarlett-web builds "
     "the Dioxus interface. rust/ keeps tools, replay and the Verified Factory workspace."),
    d["sections"]["baseline"]["notes"][1],
]
chg = s["baseline"]["changes_since_the_previous_integration"]
chg["notes"] = [
    (f"The [44-commit change set]({GH}/compare/f84e2533...42db5275) touched 2,997 files, adding 61,005 lines and "
     "removing 98,900. Most of the churn is the consolidation into four crates. Preserve these behaviors when moving "
     "ownership.")]
chg["migration_guards"] = chg["migration_guards"] + [
    {"area": "Four-crate consolidation",
     "preserve": "Package boundaries checked by the architecture example. Decisions live in scarlett-core.",
     "block_if": "A decision moves back into an adapter, or the workspace stops sharing one lockfile."},
    {"area": "Publication evidence",
     "preserve": "Named, unfiltered Cargo test evidence and Ed25519 receipts bound to tree, base, generation, artifact, toolchain, branch and expiry.",
     "block_if": "A filtered, empty or compile-only run authorizes publication, or a receipt verifies against a key the builder holds."},
    {"area": "Dispatch and recovery",
     "preserve": "Atomic claims across stages, fenced reclaim and turn recovery after restart.",
     "block_if": "A later-stage failure leaves an earlier lease, or a restarted worker repeats a committed effect."},
    {"area": "Jira",
     "preserve": "Retired in 1f953cc9 with its status route and replays.",
     "block_if": "Jira code or routes return without a decision that restores the adapter."},
]
own = s["baseline"]["existing_components_and_their_target_ownership"]
own["notes"] = ["Paths are relative to the repository root. Former package names under rust/ map to the modules below.",
                own["notes"][1]]
own["ownership"] = [
    {"responsibility": "Boot and local operations",
     "source": "scarlett-server/src/main.rs, rust/deploy-native-rs, rust/factory-ops-cli, deploy/systemd",
     "decision": "Keep one service composition root and explicit configuration for each process role. The application listener binds loopback only."},
    {"responsibility": "HTTP, web and compatibility",
     "source": "scarlett-server/src/api/http/router.rs, scarlett-web/src, scarlett-runtime/src/mcp, tools/browser-e2e",
     "decision": "Preserve paths, typed errors, streaming order and feature flags. Narrow handlers to parsing and authorization. Every operation meets API-001."},
    {"responsibility": "Cards and intent",
     "source": "scarlett-runtime/src/boards, scarlett-core/src/board_engine, scarlett-core/src/board_workflow, scarlett-core/src/decisions, scarlett-runtime/src/run_start",
     "decision": "Own contracts, revisions, proposals and approvals once. Changes require a durable decision."},
    {"responsibility": "Dispatch",
     "source": "scarlett-runtime/src/dispatcher, scarlett-core/src/contracts, scarlett-runtime/src/pg, scarlett-server/src/api/dispatch/dispatch-runtime.rs",
     "decision": "Preserve claims and PostgreSQL fencing. Validate the pure cycle against the adapter by differential replay."},
    {"responsibility": "Agent execution",
     "source": "scarlett-runtime/src/turn, scarlett-runtime/src/turn_pg, scarlett-runtime/src/providers, scarlett-server/src/api/agents/controller-turn.rs",
     "decision": "Make one state transition path authoritative for streaming and resumption. Keep provider-specific translation at the edge."},
    {"responsibility": "Workspace and tools",
     "source": "scarlett-runtime/src/sandbox, scarlett-runtime/src/workspace, scarlett-runtime/src/session_runtime, scarlett-runtime/src/run_start/checkout.rs",
     "decision": "Put checkout ownership, process limits and artifact handling under the worker supervisor."},
    {"responsibility": "Review",
     "source": "rust/verified-factory, rust/review-approval-rs, scarlett-server/src/api/source_control/verification.rs, scarlett-runtime/src/bin/scarlett-verify.rs",
     "decision": "Keep the local review board. A standalone verifier holds the receipt signing key."},
    {"responsibility": "Signals",
     "source": "scarlett-runtime/src/feed, scarlett-runtime/src/metrics, scarlett-runtime/src/events, scarlett-runtime/src/flow, scarlett-runtime/src/health",
     "decision": "Derive dashboards from committed events. Keep analytical queries off the scheduler."},
    {"responsibility": "Providers and integrations",
     "source": "scarlett-runtime/src/github, scarlett-runtime/src/gitlab, scarlett-runtime/src/linear, scarlett-runtime/src/slack, scarlett-runtime/src/auth",
     "decision": "Retain provider-specific adapters. Resolve credentials in the active scope immediately before use. Jira is retired."},
    {"responsibility": "Specialized workloads",
     "source": "scarlett-runtime/src/reconcile, scarlett-runtime/src/reconcile_attach",
     "decision": "Preserve workload policies without creating a second writer for the same target reference."},
]

# ---------------------------------------------------------------- endpoints
e = s["endpoints"]
e["notes"] = [e["notes"][0],
              ("The implementation registry at 42db5275 has 548 generated base declarations and 7 conditional GitLab declarations, plus 4 wrapper checks. The cleaned v4 contract contains 563 operations, 562 live and one retired. "
               "GET /web/jira/status was retired with the Jira integration in 1f953cc9. Route registration, a mounted "
               "handler, availability in a deployment and successful execution are separate facts.")]
inv = e["inventory"]
inv[0] = {"type": "Generated base declarations", "count": 548,
          "scope": "The TLA+ catalog also records 7 conditional GitLab declarations and 4 wrapper checks; together these are 559 declarations before wildcard expansion."}
idx = e["complete_declaration_index"]
assert "/web/jira/status" in idx["base"]["GET"]
idx["base"]["GET"] = [p for p in idx["base"]["GET"] if p != "/web/jira/status"]
ref = e["reference"]
e["reference"] = {"file": "Scarlett-HTTP.openapi.yaml", "declarations": 559, "operations": 562, "imported": 382,
                  "handler_derived_rows": 177, "wildcard_rows": 3, "contract_file": "Endpoint-contract.yaml",
                  "contract_operations": 563, "retired_operations": 1, "live_checked": False}

# ---------------------------------------------------------------- rollout seams
s["rollout"]["where_to_cut_duplication"]["consolidation"] = [
    {"seam": "turn/controller_turn.rs, turn/turn_loop.rs and turn/responses_tool_loop.rs",
     "owner": "A common transition function with provider, streaming and storage adapters",
     "preserve": "Correct ordering across streaming, parked approvals, denial, retry, cancellation and terminal reasons."},
    {"seam": "providers/ and turn/rig_http.rs",
     "owner": "Provider gateway with connection pools scoped to endpoint, credential, policy and tenant",
     "preserve": "Header isolation, usage attribution, time to first token, cancellation and response redaction."},
    {"seam": "turn/sandbox_tool_runner.rs and sandbox/supervisor.rs",
     "owner": "One bounded supervisor service per host",
     "preserve": "Per-job worktree, limits, process-group cleanup and a distinct cancellation token."},
    {"seam": "scarlett-server/src/api/agents/controller-turn.rs and turn_pg/sink.rs",
     "owner": "Async turn orchestration and a fenced transcript writer",
     "preserve": "Acknowledgment after durable commit, no unbounded buffering, no blocked event-loop thread."},
    {"seam": "dispatcher/ and the Verified Factory engine",
     "owner": "Production adapter plus a pure decision core validated by differential replay",
     "preserve": "Existing ownership rules, interactive ordering, settlement and lost-wake recovery."},
    {"seam": "Session Git, automated publication and provider integration",
     "owner": "One intent and receipt model with separate explicit policies for manual and automated writes",
     "preserve": "Existing session authority, base and tree checks, remote reconciliation and audit."},
    {"seam": "Scripts, smoke helpers and operator orchestration",
     "owner": "One maintained Rust acceptance driver with thin launchers",
     "preserve": "Reproducible fixtures, independent negative controls, cleanup and archived trace comparison."},
]

# ---------------------------------------------------------------- provenance
read_order = [
    "README.md", "crates/scarlett-server/src/main.rs", "crates/scarlett-core/src/lib.rs",
    "crates/scarlett-core/src/contracts/factory_dispatch_cycle.rs", "crates/scarlett-runtime/src/dispatcher/serve.rs",
    "crates/scarlett-runtime/src/pg/factory_dispatch_leases.rs", "crates/scarlett-runtime/src/providers/mod.rs",
    "crates/scarlett-runtime/src/turn/round_driver.rs", "crates/scarlett-runtime/src/turn/controller_turn.rs",
    "crates/scarlett-runtime/src/turn/turn_loop.rs", "crates/scarlett-runtime/src/turn/sandbox_tool_runner.rs",
    "crates/scarlett-runtime/src/sandbox/supervisor.rs", "crates/scarlett-runtime/src/sandbox/compiler_image.rs",
    "crates/scarlett-runtime/src/artifacts.rs", "crates/scarlett-runtime/src/run_start/checkout.rs",
    "crates/scarlett-runtime/src/run_start/checkout/publication.rs", "crates/scarlett-runtime/src/bin/scarlett-verify.rs",
    "crates/scarlett-server/src/api/http/router.rs", "crates/scarlett-server/src/api/identity/request-gate.rs",
    "crates/scarlett-server/src/api/factory-legacy-api-gate.rs", "crates/scarlett-server/src/api/http/route-registry-api.generated.rs",
    "crates/scarlett-server/src/api/automations/automation-runs.rs", "crates/scarlett-server/src/api/agents/controller-turn.rs",
    "crates/scarlett-server/src/api/github/github-project-git.rs", "crates/scarlett-server/src/api/source_control/verification.rs",
    "crates/scarlett-server/examples/acceptance.rs", "rust/verified-factory/crates/engine/src/domain.rs",
    "rust/verified-factory/crates/shell/src/lib.rs", "rust/verified-factory/specs/control_plane.qnt",
    "rust/verified-factory/specs/lease_pool.qnt", "verification/tla/Scheduler.tla", "scripts/verified-one.sh",
]
for p in read_order:
    assert p in files, p
p = s["provenance"]
p["notes"] = [p["notes"][0],
              ("The specification stands alone offline. Source links point to the implementation baseline 42db5275 "
               "and require repository access. For a new release, record a new commit, rerun the checks and preserve "
               "the earlier evidence under its original identity.")]
p["read_the_implementation_in_this_order"]["files"] = [{"path": f, "url": f"{GH}/blob/{NEW}/{f}"} for f in read_order]
p["all_cargo_manifest_locations"]["notes"] = [
    (f"{len(listed)} of the {len(manifests)} manifests at 42db5275, omitting two retired worker crates: the workspace root, its four members, a web proof crate, tools and "
     "the excluded rust/ and verification/ packages. This count is different from the number of independently "
     "deployed services.")]
p["all_cargo_manifest_locations"]["paths"] = listed
p["evidence_by_revision"]["revisions"] = p["evidence_by_revision"]["revisions"][:4] + [
    {"source": f"[f84e2533]({GH}/commit/f84e2533)",
     "evidence": "Baseline of the v3 contract and its TLC records. Superseded as the implementation reference by 42db5275."},
    {"source": "v3 bundle (Scarlett-v3)",
     "evidence": "Five passing finite checks, 36 fault controls and catalog validation, reproduced exactly with the same TLC build for v4."},
    {"source": f"[42db5275]({GH}/commit/42db5275)",
     "evidence": ("Implementation baseline for v4: inventory, path relocation, endpoint classification of the cleaned 563 "
                  "operations, HTTP contract model and implementation status. Read-only review. A production "
                  "acceptance record is still required.")},
]

yaml.Dumper.ignore_aliases = lambda *a: True
with open(OUT, "w") as fh:
    yaml.dump(v, fh, sort_keys=False, allow_unicode=True, width=120)
print("wrote", OUT, "requirements", len(v["requirements"]), "manifests", len(manifests), "tracked", tracked, "rust", rust_files)
