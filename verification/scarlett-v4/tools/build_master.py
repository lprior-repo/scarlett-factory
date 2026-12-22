"""Build the v4 master specification ScarlettFactory.md.

Inputs (all produced earlier in this build):
  v3 ScarlettFactory.md            starting text for chapters v4 keeps
  Implementation-status.yaml       implementation chapter
  Scarlett-Factory-Spec.yaml (v4)  catalog for tables
  Endpoint-contract.yaml           HTTP chapter and Appendix C
  TLC logs and result files        every number in the results tables
  ScarlettFactory.tla, ScarlettHTTP.tla, configurations  embedded verbatim
Every replacement must match exactly once or the build stops.
"""
import collections
import json
import re
import sys
from pathlib import Path
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parent))
from relocate import NEW, OLD, lines_at, relocate_ref  # noqa: E402

import os
B = Path(os.environ.get("SCARLETT_BUNDLE", Path(__file__).resolve().parent.parent))
V3 = Path(os.environ.get("SCARLETT_V3_SOURCE", B / "ScarlettFactory.md"))
GH = "historical-source://external-archive"
status = yaml.safe_load(open(B / "Implementation-status.yaml"))
cat = yaml.safe_load(open(B / "Scarlett-Factory-Spec.yaml"))
runs = cat["model_checks"]
ec = yaml.safe_load(open(B / "Endpoint-contract.yaml"))
appendix_ops = open(B / "http/appendix_operations.md").read()

text = open(V3).read()
cut = text.index("## TLA+ source and configurations")
body = text[:cut]


def once(old, new):
    global body
    n = body.count(old)
    if n != 1:
        raise SystemExit(f"expected exactly one match, found {n}: {old[:90]!r}")
    body = body.replace(old, new)


def between(start, end):
    a = body.index(start)
    b = body.index(end, a)
    return body[a:b]


def blob(path, a=None, b=None):
    url = f"{GH}/blob/{NEW}/{path}"
    if a:
        url += f"#L{a}" + (f"-L{b}" if b and b != a else "")
    return url


def fn_line(path, name):
    pat = re.compile(rf"\bfn\s+{re.escape(name)}\s*[<(]")
    for i, line in enumerate(lines_at(NEW, path) or [], 1):
        if pat.search(line):
            return i
    raise SystemExit(f"fn {name} not in {path}")


def ref_link(ref, label=None):
    m = re.match(r"^([^:]+?)(?::(\d+)(?:-(\d+))?)?$", ref)
    return f"[`{label or ref}`]({blob(m.group(1), m.group(2), m.group(3))})"


def ev(e):
    if e["kind"] == "test":
        return f"[`{e['name']}`]({blob(e['file'], fn_line(e['file'], e['name']))})"
    if e["kind"] == "commit":
        return f"[{e['ref'][:8]}]({GH}/commit/{e['ref']})" + (f" {e['note']}" if e.get("note") else "")
    return ref_link(e["ref"]) + (f" {e['note']}" if e.get("note") else "")


def cell(s):
    return str(s).replace("|", "\\|").replace("\n", " ").strip()


WORD = {"done": "Done", "partial": "Partial", "not_started": "Not started", "covered": "Covered", "missing": "Missing"}
RUNS = {"cargo_test": "cargo test", "cargo_test_pg": "PostgreSQL, ignored by default",
        "acceptance_example": "acceptance example", "example_binary": "example binary"}

# ======================================================================== header
once("# Scarlett Factory v3 — Architecture, formal specification and acceptance",
     "# Scarlett Factory v4 — Architecture, formal specification, HTTP contract and acceptance")
once(f"**Baseline** [Scarlett Factory upstream archive · f84e2533]({GH}/tree/{OLD})  \n",
     f"**Baseline** [Scarlett Factory upstream archive · 42db5275]({GH}/tree/{NEW}) — contract, models and implementation status  \n")
once("**Present** refers to the pinned source. **Measured** refers to an earlier run or lab. "
     "**Proposed** describes a design or target that still requires validation.",
     "**Present** refers to source at 42db5275. **Measured** refers to an earlier run or lab. **Proposed** describes a "
     "design or target that still requires validation. **Implemented** states how far the Rust at 42db5275 meets the "
     "contract.\n\n"
     "> **What v4 adds.** The contract and both TLA+ modules are re-baselined to 42db5275. All 563 cleaned HTTP "
     "operations is classified from its handler, re-audited against the code and checked in a new model, ScarlettHTTP. The lifecycle model's "
     "instance-specific checks are made general and checked with more competitors and deeper retries. Every "
     "requirement, case, milestone, rule and seam carries an implementation status. This file is the single complete "
     "specification: the TLA+ sources and every operation contract are reproduced in it.")
once("## Contents\n\n",
     "## Contents\n\n- [Using this specification to build Scarlett](#using-this-specification-to-build-scarlett)\n"
     "- [Implementation status at 42db5275](#implementation-status-at-42db5275)\n"
     "- [The HTTP contract](#the-http-contract)\n")
once("- [Appendix B — Source map and evidence ledger](#source-map-and-evidence-ledger)",
     "- [Appendix B — Source map and evidence ledger](#source-map-and-evidence-ledger)\n"
     "- [Appendix C — Every HTTP operation](#every-http-operation)")

# ======================================================================== using the spec
using = """## Using this specification to build Scarlett

This document is written to be implemented from. Read it in this order and keep these rules.

1. **Sources of truth.** The TLA+ modules decide behavior. The catalog ([Scarlett-Factory-Spec.yaml](Scarlett-Factory-Spec.yaml)) and the operation contracts ([Endpoint-contract.yaml](Endpoint-contract.yaml)) are the same facts in data form. Prose explains them. If prose and a model disagree, the model wins and the prose is a defect to report.
2. **One requirement, one property, one test.** Each requirement names the TLA+ properties that check it. For every property, write a Rust test or acceptance step that drives the same stimulus and asserts the same outcome, and cite it in [Implementation-status.yaml](Implementation-status.yaml). A property without a test is unfinished work.
3. **Every HTTP operation has a contract.** Implement and test each entry in [Appendix C](#every-http-operation) against the properties it lists. Treat a listed gap as a defect to fix, not as documented behavior.
4. **State machines, not flags.** Implement the lifecycle as the transitions in ScarlettFactory.tla: one function per action, guards checked before effects, terminal reasons as typed values. Keep clocks, randomness, I/O and credentials outside those transitions.
5. **Never weaken a check to pass.** A failing invariant means the code or the contract is wrong. Change the contract only with a separate reviewed decision, regenerate the catalog and models, and rerun every configuration and fault control.
6. **Regenerate, do not hand-edit.** The catalog block in ScarlettFactory.tla and all of ScarlettHTTP.tla are generated. The tools are in [tools](tools/). After any change, regenerate fresh HTTP controls with `TLA2TOOLS=/path/to/tla2tools.jar python3 http/run_controls.py /external/fresh-control-run`, then run `python3 validate_v4.py . <checkout> --http-control-evidence /external/fresh-control-run`.

"""
once("## Implementation status at 42db5275", "") if "## Implementation status at 42db5275" in body else None
body = body.replace("## Formal specification and results\n", using + "@@IMPL@@\n## Formal specification and results\n", 1)

# ======================================================================== implementation chapter
s = status
sm, sa = s["summary"]["milestones"], s["summary"]["acceptance_cases"]
r = s["repository"]["since_contract_baseline"]
inv = s["http_inventory"]
ch = []
a = ch.append
a("## Implementation status at 42db5275\n")
a(f"**Partly implemented, not releasable.** This chapter measures the Rust at [{NEW[:8]}]({GH}/tree/{NEW}) against "
  "this contract. Statuses come from a read-only review of source and tests. Nothing was built or run, so a cited test "
  "can still fail. The machine-readable form is [Implementation-status.yaml](Implementation-status.yaml), and "
  "[validate_v4.py](validate_v4.py) resolves every cited test, file, line and commit and rejects inconsistent counts. Its current HTTP fault-control check requires an external fresh evidence root produced by `http/run_controls.py`; historical captures remain historical.\n")
a("| Measure | Result at 42db5275 |\n|---|---|")
a(f"| Milestones | {sm['done']} done · {sm['partial']} partial · {sm['not_started']} not started |")
a(f"| Acceptance cases | {sa['covered']} covered · {sa['partial']} partial · {sa['missing']} missing |")
a(f"| HTTP operations | 563 cleaned contracts · {sum(1 for c in ec['contract'] if c['gaps'])} with recorded gaps · supplied model results are historical |")
a(f"| Overall | {cell(s['summary']['estimate'])} |")
a(f"| Since f84e2533 | {r['commits']} commits, {r['files_changed']:,} files, +{r['insertions']:,} / −{r['deletions']:,} lines. "
  f"Commit [{r['consolidation_commit']}]({GH}/commit/{r['consolidation_commit']}) merged the packages under `rust/` into four crates. |\n")
a("### Findings that block release\n")
for iid in s["summary"]["headline_risks"]:
    o = s["implementation_obligations"][iid]
    evs = "; ".join(ev(e) for e in o["evidence"])
    a(f"- **{iid} · {o['title']}.** {cell(o['finding'])}" + (f" Evidence: {evs}." if evs else "") + f" *Exit:* {cell(o['exit'])}")
a("\n### Milestones\n")
a("| Stage | Status | Estimate | Evidence | Remaining |\n|---|---|---:|---|---|")
for mid, mv in s["milestones"].items():
    a(f"| {mid} | {WORD[mv['status']]} | {mv['estimate_percent']}% | {'<br>'.join(ev(e) for e in mv['evidence']) or '—'} | "
      f"{'<br>'.join(cell(x) for x in mv['remaining']) or '—'} |")
a("\nEstimates are reviewer judgement against each exit condition, not a computed metric.\n")
a("### Requirements\n")
a("| Requirement | Status | Implemented | Remaining |\n|---|---|---|---|")
for rid, rv in s["requirements"].items():
    a(f"| {rid} | {WORD[rv['status']]} | {cell(rv['implemented'])} | {cell(rv['remaining'])} |")
a("\n### Publication and retry rules in Rust\n")
a("| Rule | Status | Note |\n|---|---|---|")
for row in s["contract_rules"]:
    a(f"| {cell(row['rule'])} | {WORD[row['status']]} | {cell(row['note'])} |")
a("\n| Effect | Status | Implementation |\n|---|---|---|")
for row in s["effect_kinds"]:
    a(f"| {row['effect']} | {WORD[row['status']]} | {ref_link(row['ref']) if row['ref'] != 'none' else '—'} |")
a("\n### Acceptance coverage\n")
a("A case is covered when a test asserts the required observable outcome. Cases marked PostgreSQL run only with "
  "`--ignored` and `SCARLETT_PG_TEST_URL`. Until IMP-001 is fixed, several of them report success without a database.\n")
a("| Case | Coverage | Runs under | Tests | Gap |\n|---|---|---|---|---|")
for cid, cv in s["acceptance_cases"].items():
    tests = "<br>".join(ev({"kind": "test", **t}) for t in cv["tests"]) or "—"
    a(f"| {cid} | {WORD[cv['coverage']]} | {', '.join(RUNS[x] for x in cv['runs_under']) or '—'} | {tests} | {cell(cv['gap'])} |")
a("\n### Implementation obligations\n")
a("Each obligation is a difference between the code and this contract. Fixing one never requires changing a model.\n")
a("| ID | Severity | Obligation | Relates to | Exit |\n|---|---|---|---|---|")
for iid, o in s["implementation_obligations"].items():
    a(f"| {iid} | {o['severity']} | {cell(o['title'])} | {', '.join(o['relates_to'])} | {cell(o['exit'])} |")
a("\n**Order of work**\n")
for w_ in s["next_work"]:
    a(f"{w_['order']}. **{w_['item']}** {s['implementation_obligations'][w_['item']]['title']}. {w_['why']}")
a("")
body = body.replace("@@IMPL@@\n", "\n".join(ch) + "\n")

# ======================================================================== formal chapter
L = runs["lifecycle"]
H = runs["http"]
fc = []
f = fc.append
f("## Formal specification and results\n")
f("**These are historical results from the source snapshot, not checks run on this bundle.** Two TLA+ modules define Scarlett. ScarlettFactory covers the job lifecycle, scheduling, "
  f"rollout and operator evidence. ScarlettHTTP models 563 cleaned HTTP operations. In ScarlettFactory, "
  f"{len(L['positive'])} exhaustive positive configurations pass and all {L['controls_detected']} lifecycle fault controls fail as specified. "
  f"In the supplied HTTP capture, {H['contract_passed']} of {H['families']} resource families pass in contract mode, "
  f"{H['contract_distinct']:,} distinct states in total. The {H['controls_detected']} historical HTTP fault-control logs lack preserved invocation configs and remain incomplete historical observations, not verified mutation-test coverage. Current control coverage requires a new fresh external run. These are historical results from the supplied records, not checks run on this bundle.\n")
f("| Configuration | Specification | Distinct states | Depth | What it requires |\n|---|---|---:|---:|---|")
desc = {"ScarlettFactory": "A01–A20 and every driver, including deep retry caps for two competitors",
        "Three": "Three competitors under the standard caps: all terminate, accepted updates chain, effects reach audit",
        "Contention": "Three competitors in every contention driver and variant, including deep retry caps",
        "Scheduler": "Dependency join, capacity, takeover, scoped access and immutable pins",
        "Rollout": "M0–M8 evidence, quality and performance gates, freeze, drain and rollback",
        "Evidence": "Live, scripted, hybrid and historical results stay distinct across restart, replay and retest"}
for rr in L["positive"]:
    f(f"| [{rr['configuration']}](checks/lifecycle/{rr['name']}.log) | {rr['specification']} | {rr['distinct']:,} | {rr['depth']} | {desc.get(rr['name'], '')} |")
f("")
f("### What changed in the models in v4\n")
f("- **Generic outcomes.** v3's `Outcome` fixed which job loses and how many publish, which only holds for the scripted "
  "two-job drivers and three-job Parallel. With three competitors in Denied, or four in Parallel, correct behavior "
  "failed it. v4 states a contention outcome that holds for any number of jobs: every competitor ends accepted, "
  "generation-exhausted or budget-exhausted; losers never publish; someone publishes; each later A15 publication was "
  "re-based. v3's exact oracle still applies to the instances it was written for (`ReferenceInstance`).\n"
  "- **No literal bounds in safety properties.** `BudgetSafe` asserted `gen <= 2` beside `gen <= GenCap`. A deeper "
  "retry cap failed on correct behavior. The literal is gone.\n"
  "- **Liveness covers every job.** `Recovered` quantified over jobs 1–3. It now covers 1–4.\n"
  "- **A15 covers two or more candidates.** Losers may end exhausted when their funded retries run out.\n"
  "- **More competitors and deeper retries are permanent checks.** The `deep` variant gives Parallel a budget of six "
  "and three generations. `ContentionSpec` runs three competitors through every contention driver and variant. "
  "`FourSpec` runs four.\n"
  "- **The catalog is generated.** The catalog block is rendered from the YAML. The historical `CatalogOK` record "
  "checks the captured implementation inventory at 42db5275: 548 generated base declarations, 7 conditional GitLab "
  "declarations and 4 wrapper checks (559 declarations total), across 456 path patterns, 41 manifests, and 11 "
  "requirements in dependency order. Wildcards expand to 562 live method/path operations; the cleaned model includes "
  "the retired operation for 563 contract operations.\n"
  "- **Action coverage is complete.** Every action and branch fires in some reachable state. The only never-evaluated "
  "expressions are caller and branch pairs that cannot meet by construction, each reached through another caller.\n")
body = body.replace(between("## Formal specification and results\n", "### How to read the bundle"), "\n".join(fc) + "\n")

once("| Which files were checked? | [Verification report](Verification.md) and [checksums](SHA256SUMS) |",
     "| Which HTTP behavior must each operation have? | [Appendix C](#every-http-operation), [Endpoint-contract.yaml](Endpoint-contract.yaml) and [ScarlettHTTP.tla](ScarlettHTTP.tla) |\n"
     "| How much of the contract does the Rust meet? | [Implementation status](Implementation-status.yaml), its [schema](Implementation-status.schema.yaml) and [validator](validate_v4.py) |\n"
     "| Where did a v3 path move? | [Path map](Path-map.yaml) and [relocated route lookup](HTTP-coverage-42db5275.csv) |\n"
     "| Which files were checked? | [Verification report](Verification.md) and [checksums](SHA256SUMS) |")

# Reproduction: replace the v3 block
repro_old = between("### Reproduction\n", "### Fault controls")
repro_new = """### Reproduction

Use a JDK and TLC to reproduce the records from the supplied configurations. These captured historical results were not run against this bundle. Run each lifecycle configuration from the extracted folder. Separate metadata directories for concurrent runs.

```text
java -Xmx3g -XX:+UseParallelGC -cp /path/to/tla2tools.jar tlc2.TLC -noGenerateSpecTE -workers 1 -config Contention.cfg ScarlettFactory
```

Run the HTTP model one family at a time. The script writes the configuration and runs TLC with one worker, which the reachability check requires.

```text
http/mkcfg.sh 23 contract none > f23.cfg
java -Xmx1500m -cp /path/to/tla2tools.jar tlc2.TLC -noGenerateSpecTE -workers 1 -config f23.cfg ScarlettHTTP
http/run_mode.sh contract      # all families
TLA2TOOLS=/path/to/tla2tools.jar python3 http/run_controls.py /external/fresh-control-run
python3 validate_v4.py . /path/to/preserved-source-archive --http-control-evidence /external/fresh-control-run
sha256sum -c SHA256SUMS
```

After finalizing any modified inputs or generated documents, regenerate the complete bundle-relative `SHA256SUMS` before distribution.

Expect no errors and an empty queue for every positive run. In as-built mode, the families listed under [the HTTP contract](#the-http-contract) fail with the listed property, and every other family passes. For each control, expect the specific property listed below. A parse error, timeout, unexpected deadlock or unchecked property never counts as detection. Historical HTTP-control logs without preserved invocation configs remain historical and are not backfilled; current control coverage comes only from the fresh external evidence root.

"""
body = body.replace(repro_old, repro_new)

http_ctl = ["\n**Historical HTTP-control captures.** The supplied logs lack invocation configs and are not current mutation-test evidence. Reproduce current controls with `http/run_controls.py` into a fresh external evidence root and pass it to `validate_v4.py --http-control-evidence`. The links below remain historical captures.\n",
            "| Fault | Family | Historical expected property/log |\n|---|---:|---|"]
for c in H["controls"]:
    http_ctl.append(f"| {c['fault']} | {c['family']} | [{c['expected']}](checks/http/controls/{c['fault']}.log) |")
fault_end = body.index("## Formal acceptance traceability")
body = body[:fault_end] + "\n".join(http_ctl) + "\n\n" + body[fault_end:]

# ======================================================================== traceability updates
once("| A15 | Two attempts may seal before `Deliver`. The parent/index guard requeues the stale candidate and `Outcome` requires the second committed snapshot to use generation 2. | PUB-001, FORM-001 |",
     "| A15 | Two or more attempts may seal before `Deliver`. The parent/index guard requeues each stale candidate. `GenericOutcome` requires every later publication to be re-based (generation ≥ 2) and every loser to end exhausted; ContentionSpec checks three competitors. | PUB-001, FORM-001 |")
once("| SELF-001 | A19, A20 | Separate review and rollback states are represented. | Demonstrate independent evaluator control and live stop/reconcile/rollback behavior. |",
     "| SELF-001 | A19, A20 | Separate review and rollback states are represented. | Demonstrate independent evaluator control and live stop/reconcile/rollback behavior. |\n"
     "| API-001 | A01, A16, A17, A18 | ScarlettHTTP checks every operation against its kind: purity, refusal, availability, gating, request IDs, natural keys, cascades, external effects and streams. | Per-operation tests against Appendix C, run under the real middleware and feature flags. |")
once("| A15 | Two verified candidates race on the same target. | One wins the expected-head update. The other is re-based and reverified. |",
     "| A15 | Two or more verified candidates race on the same target. | One wins each expected-head update. Every loser is re-based and reverified, or ends with generation-exhausted or budget-exhausted when its funded retries run out. |")

# ======================================================================== baseline chapter (from the implementation data)
crates = status["repository"]["rust_lines_by_area"]
once(between("**Present.** The design baseline is", "### Changes since the previous integration"),
     f"**Present.** The baseline is [Scarlett Factory upstream archive at 42db5275]({GH}/tree/{NEW}). The repository holds "
     f"**{status['repository']['tracked_files']:,} tracked files**, including **{status['repository']['rust_files']:,} Rust files** "
     f"and **{status['repository']['cargo_manifests']} Cargo manifests**. One Cargo workspace with four members owns the "
     "application: `scarlett-core` holds deterministic decisions, `scarlett-runtime` holds adapters and workers, "
     "`scarlett-server` serves HTTP and `scarlett-web` builds the Dioxus interface. The workspace forbids unsafe code and "
     "shares one lockfile. `rust/` keeps tools, replay, Velvet workloads and the Verified Factory workspace outside it.\n\n"
     "| Area | Rust lines |\n|---|---:|\n" + "".join(f"| `{k}` | {v:,} |\n" for k, v in crates.items()) +
     "\nThis is an inventory and a focused review of execution, verification, storage and HTTP paths. It does not "
     "establish line-by-line review, successful execution of every endpoint or passing tests for this revision.\n\n")
chg = cat["sections"]["baseline"]["changes_since_the_previous_integration"]
once(between("The [18-commit change set]", "| Area | Change to preserve |"), chg["notes"][0].replace("Preserve these behaviors when moving ownership.", "") +
     "Other work bounded provider streams, required named Cargo test evidence for publication, bound parked approvals to "
     "the exact tool and arguments, made dispatch claims atomic, deferred and bounded sandbox workers, reconciled "
     "ambiguous pull request creation and moved acceptance into one Rust driver. Preserve these behaviors when moving ownership.\n\n")
guards = chg["migration_guards"]
gtab = "| Area | Change to preserve | Regression that must block migration |\n|---|---|---|\n" + \
       "".join(f"| {cell(g['area'])} | {cell(g['preserve'])} | {cell(g['block_if'])} |\n" for g in guards)
once(between("| Area | Change to preserve |", "### Existing components and their target ownership"), gtab + "\n")
own = cat["sections"]["baseline"]["existing_components_and_their_target_ownership"]
otab = own["notes"][0] + "\n\n| Responsibility | Module at 42db5275 | Decision |\n|---|---|---|\n" + \
       "".join(f"| {cell(o['responsibility'])} | {cell(o['source'])} | {cell(o['decision'])} |\n" for o in own["ownership"])
once(between("Paths in this document are relative to the repository root. Package names below are under `rust/`.", "> **Consolidation rule.**"), otab + "\n")

# ======================================================================== rollout
seams = {x["seam"]: x for x in status["seams"]}
seam_status = [seams[k] for k in ["One turn transition function", "Provider gateway with scoped connection pools",
                                  "One bounded supervisor per host", "Async orchestration and fenced transcript writer",
                                  "Pure decision core with differential replay",
                                  "One intent and receipt model for manual and automated writes",
                                  "One Rust acceptance driver with thin launchers"]]
stab = ("Paths are under `crates/scarlett-runtime/src` unless shown otherwise.\n\n"
        "| Current seam | Proposed single owner | What must survive | Status at 42db5275 |\n|---|---|---|---|\n")
for row, st in zip(cat["sections"]["rollout"]["where_to_cut_duplication"]["consolidation"], seam_status):
    stab += f"| {cell(row['seam'])} | {cell(row['owner'])} | {cell(row['preserve'])} | {WORD[st['status']]}. {cell(st['remaining'])} |\n"
once(between("| Current seam | Proposed single owner | What must survive |", "### Deployment and migration"), stab + "\n")
for mid, mv in status["milestones"].items():
    i0 = body.index(f"| {mid} · ")
    i1 = body.index("\n", i0)
    body = body[:i1] + f" {WORD[mv['status']]}, ~{mv['estimate_percent']}% |" + body[i1:]
once("| Stage | Work and ownership | Exit condition |\n|---|---|---|",
     "| Stage | Work and ownership | Exit condition | Status at 42db5275 |\n|---|---|---|---|")
once("### Deployment and migration\n",
     "### How the build swarm should work on Scarlett\n\n"
     "On 2026-12-18 and 2026-12-19, 60 to 80 parallel agents landed 150 commits. About 87 of the 140 non-merge commits "
     "ported API surface, about 42 touched contract concerns, and nine reaper commits rescued work from abandoned "
     "worktrees. Three registry files took 68 edits between them. The split is by keyword and path, so treat it as approximate.\n\n"
     "- Give each deep refactor (IMP-002, IMP-003, IMP-004) one owner with a written plan. Use the swarm for independent, gated work such as Appendix C operations.\n"
     "- Register routes per API domain so ports never edit a shared file (IMP-009).\n"
     "- Require agents to commit checkpoints early. Rescued work passes the same gates as any other commit.\n"
     "- Score the swarm with this document's own metric: verified, integrated changes per hour and their cost, including failed and rescued attempts.\n\n"
     "### Deployment and migration\n")

# ======================================================================== HTTP chapter
asb = H["asbuilt_failures"]
hc = []
h = hc.append
h("## The HTTP contract\n")
h(f"**All 563 cleaned operations are modeled. Contract-mode results are historical; {len(asb)} {'family failed' if len(asb) == 1 else 'families failed'} as built in the supplied capture.** Each operation "
  "was classified by reading its handler at 42db5275 in 28 independent passes, corrected with the router gate "
  "taken from the code, then re-checked by three further sweeps described below. [ScarlettHTTP.tla](ScarlettHTTP.tla) is generated from that data. It checks every operation "
  "against the invariants for its kind, in two modes: the contract Scarlett must implement, and the behavior the "
  "handlers have today.\n")
h("### Access model\n")
h("The application listener binds 127.0.0.1. Every request passes one router gate. Paths under `/api` are admitted "
  f"when they are on a public allowlist (API root, auth capabilities, sign-in, sign-up, refresh, logout, SSO login and "
  f"callback, and the Slack channel webhook) or when the request is local "
  f"({ref_link('crates/scarlett-server/src/api/factory-legacy-api-gate.rs:22-55', 'API gate')}). Other paths use "
  f"`auth_mode` ({ref_link('crates/scarlett-server/src/api/factory-request-gate.rs:205-232', 'native gate')}). A request "
  "is local when its Host is loopback and its Origin is loopback or absent. That defends against DNS rebinding and "
  "cross-site requests. It is sound only while the listener stays loopback-only (IMP-014).\n")
h("**Contract.** Every operation that changes state passes the local-caller gate, except auth bootstrap (sign-in, "
  "sign-up, refresh, logout). Handler checks such as project or owner scope apply on top.\n")
h("### Resource model\n")
h(f"Resources come from path structure. A node is an addressable resource (a path ending in a parameter) or a deletable "
  f"singleton sub-path. Its parent is the nearest ancestor node. There are {H['nodes']} nodes. A node with no create "
  f"operation is implicit: it exists whenever its parent exists. A node on which every operation is read-only is a view "
  f"and holds no state. A literal sub-path that cannot be deleted is a facet of its parent. A DELETE on a collection "
  "removes members, a `clone` adds a member, and `purge` is the hard delete of a soft-deleted resource. Dataset item "
  "history and versions are archival: they outlive a soft delete, by design.\n")
h("| Kind | Must do |\n|---|---|")
for k, d in [("read, list", "Change nothing. Require the target (or, for a list, its parent) to exist."),
             ("create", "Require the parent to exist. A natural-key create is an upsert and never adds a second instance under one key. A request-ID create takes effect once."),
             ("update", "Require the target. An idempotent update repeated leaves the same state."),
             ("delete", "Remove the target. When the last instance goes, remove every stateful descendant except archival records. Purge removes those too."),
             ("action", "Require the target. Write only records owned by it."),
             ("external effect", "Record durable intent first. Send at most once. After a lost reply, read the destination and reconcile; never resend blind."),
             ("stream", "Hold at most two open streams per family in the model. A full stream budget refuses the next one without effect.")]:
    h(f"| {k} | {d} |")
h("\n| Invariant | Meaning |\n|---|---|")
for k, d in [("HMutationsGated", "A caller that fails the gate changes no state, except through auth bootstrap."),
             ("HReadsPure", "A read or list changes no state."),
             ("HRefusalHasNoEffect", "A refused call (gate, availability, missing target or parent) changes no state."),
             ("HUnavailableHasNoEffect", "A feature-gated, configuration-dependent or retired operation is never served while unavailable."),
             ("HRequestIdOnce", "Replaying a request ID changes nothing."),
             ("HNaturalKeyUnique", "A natural-key create never adds a second instance under the same key."),
             ("HNoOrphans", "No stateful resource exists while its parent does not."),
             ("HExternalAtMostOnce", "An external intent is sent at most once."),
             ("HExternalResolves", "Every external intent is eventually reconciled (liveness)."),
             ("HStreamsBounded", "Open streams stay within their bound."),
             ("HEveryOperationServes", "Every available operation succeeds in some reachable state (postcondition).")]:
    h(f"| `{k}` | {d} |")
h("\n### How it is checked\n")
h(f"The supplied TLC capture checks one family at a time: a leaf node, its ancestors and every operation acting on them. Family 1 holds the "
  f"operations on no addressable resource. There are {H['families']} families. Callers are local, remote and, for "
  "webhooks, signed. Feature availability starts on or off. Each behavior gets enough calls to build the family's chain "
  "and then three more, which reaches every success, refusal, replay, full stream budget and busy external effect. "
  "Settings, registries and schema that belong to no addressable resource are tracked as the family root's state, so "
  "writes to them are visible to every invariant. In as-built mode the model also applies each recorded deviation: "
  "the router gate as coded, reads that run schema DDL, deletes that do not cascade and request keys kept only while "
  "active. "
  "Reachability uses TLC registers and a postcondition, so it needs one worker.\n")
h(f"| Mode | Families | Passed | Distinct states |\n|---|---:|---:|---:|")
h(f"| [contract](checks/http/contract-results.txt) | {H['families']} | {H['contract_passed']} | {H['contract_distinct']:,} |")
h(f"| [as built](checks/http/asbuilt-results.txt) | {H['families']} | {H['families'] - len(asb)} | {H['asbuilt_distinct']:,} |\n")
h("**As-built failures.** Each failing family contains an operation with a recorded gap. Every other family passes as built.\n")
h("| Family | Property | Cause |\n|---|---|---|")
for fz in asb:
    h(f"| {fz['family']} | {fz['property']} | {cell(fz['cause'])} |")
au = H["audit"]
h("\n### How the classification was verified\n")
h(f"Three independent sweeps checked the classification against the code, each by agents that had not produced it.\n")
h(f"- **Sample audit.** {au['sample']['operations']} operations ({au['sample']['selection']}) were re-read handler by "
  f"handler. {au['sample']['verdicts'].get('agree', 0)} agreed, {au['sample']['verdicts'].get('disagree', 0)} disagreed on "
  f"at least one field and {au['sample']['verdicts'].get('unsure', 0)} could not be traced. Most disagreements were "
  f"effect lists ({au['sample']['field_issues'].get('effects', 0)}), pre- and postconditions "
  f"({au['sample']['field_issues'].get('preconditions', 0) + au['sample']['field_issues'].get('postconditions', 0)}) and "
  f"duplicate handling ({au['sample']['field_issues'].get('idempotency', 0)}). Each audited operation carries its findings "
  "in Endpoint-contract.yaml under `audit`.")
h(f"- **Duplicate handling, every keyed operation.** All {au['duplicate_handling']['operations']} operations classified "
  f"as request-keyed or natural-keyed were re-checked. {au['duplicate_handling']['changed']} changed: most agent run "
  "endpoints keep a run ID only while the run is active, which is not request deduplication. Two operations where the "
  "contract needs a durable key fall short as built (IMP-015).")
h(f"- **Schema DDL, every source file.** All {au['schema_ddl']['files_swept']} files containing CREATE or ALTER "
  f"statements were traced to their callers. {au['schema_ddl']['operations_reaching_ddl']} operations reach DDL while "
  "serving a request (IMP-012). The as-built model marks each of them.")
h(f"\n{au['corrections_applied']} corrections that change modeled behavior were applied before the final runs. The "
  "remaining field-level disagreements are recorded, not silently rewritten. Treat effect lists and pre- and "
  "postconditions as a reviewed first draft: the per-operation tests decide them.\n")
h("\n### Limits\n")
h("The classification was produced by reading handlers, not by running them. The model abstracts one key per "
  "resource kind and at most two instances, ignores payload contents and timing, and treats each family independently. "
  "It establishes that the contract is consistent and that each operation's required behavior is well defined and "
  "reachable. It does not establish that a handler behaves that way: that is what the per-operation tests in Appendix C "
  "must show, under the real middleware and feature flags.\n")
once("## What an operator can call\n", "\n".join(hc) + "\n## What an operator can call\n")

# ======================================================================== endpoints appendix A edits
once("An operation can be retired, unavailable or conditional.",
     "At 42db5275 the implementation registry has 548 generated base declarations and 7 conditional GitLab declarations, plus four wrapper checks (559 total declarations). The cleaned "
     "v4 contract models 563 operations, 562 live and one retired: `GET /web/jira/status` was retired with the Jira "
     "integration in 1f953cc9. The router writes path parameters as `{snake_case}`; registry templates are unchanged. "
     "[HTTP-coverage-42db5275.csv](HTTP-coverage-42db5275.csv) relocates each row's declaration, mount and handler "
     "with an explicit match status.\n\nAn operation can be retired, unavailable or conditional.")
once("    GET      /web/jira/status\n", "")

# ======================================================================== provenance
once("The specification stands alone offline. The source links below point to a pinned GitHub revision and require repository access.",
     "The specification stands alone offline. Source links point to 42db5275 and require repository access.")
p = cat["sections"]["provenance"]
once(between("### Read the implementation in this order", "### All Cargo manifest locations"),
     "### Read the implementation in this order\n\n" +
     "".join(f"{i}.{' ' * (2 if i < 10 else 1)}[`{x['path']}`]({x['url']})\n" for i, x in enumerate(p["read_the_implementation_in_this_order"]["files"], 1)) + "\n")
once(between("### All Cargo manifest locations", "### Evidence by revision"),
     "### All Cargo manifest locations\n\n" + p["all_cargo_manifest_locations"]["notes"][0] + "\n\n" +
     "".join(f"    {m}\n" for m in p["all_cargo_manifest_locations"]["paths"]) + "\n")
ev_rows = "| Source | What it supports |\n|---|---|\n" + "".join(
    f"| {cell(x['source'])} | {cell(x['evidence'])} |\n" for x in p["evidence_by_revision"]["revisions"])
once(between("| Source                                                                      | What it supports", "Method references from the earlier Rust reviews"), ev_rows + "\n")

# ======================================================================== relocate remaining v3 source links
LINK = re.compile(rf"{re.escape(GH)}/blob/{OLD}/([^)#\s]+)(?:#L(\d+)(?:-L(\d+))?)?")


def relink(m):
    ref = m.group(1) + (f":{m.group(2)}" + (f"-{m.group(3)}" if m.group(3) else "") if m.group(2) else "")
    new_ref, st = relocate_ref(ref)
    if not new_ref:
        return m.group(0)
    mm = re.match(r"^([^:]+?)(?::(\d+)(?:-(\d+))?)?$", new_ref)
    return blob(mm.group(1), mm.group(2), mm.group(3))


body = LINK.sub(relink, body)
# v3 check logs moved under checks/lifecycle/controls; historical datasets under checks/historical
body = re.sub(r"\]\(checks/(?!lifecycle/|http/)([A-Za-z-]+)\.log\)", r"](checks/lifecycle/controls/\1.log)", body)
body = re.sub(r"\]\(checks/(wire|repeat)\.csv\)", r"](checks/historical/\1.csv)", body)
body = body.replace("](HTTP-contracts.md)", "](#every-http-operation)").replace("](HTTP-coverage.csv)", "](HTTP-coverage-42db5275.csv)")
body = body.replace("[handler reference](#every-http-operation)", "[operation contracts](#every-http-operation)")
body = body.replace("the five top-level configurations", "the seven top-level configurations")
left = LINK.findall(body)

# ======================================================================== appendices
app = [appendix_ops, "\n## TLA+ source and configurations\n",
       "The following text reproduces the checked inputs. Use the individual files for TLC. Fault settings are in "
       "[controls](controls/) and [http/controls.json](http/controls.json).\n"]
for name in ["ScarlettFactory.cfg", "Three.cfg", "Contention.cfg", "Four.cfg", "FourSimulate.cfg", "Scheduler.cfg", "Rollout.cfg", "Evidence.cfg"]:
    app.append(f"<details><summary>{name}</summary>\n\n```text\n{open(f'{B}/{name}').read().rstrip()}\n```\n\n</details>\n")
app.append(f"<details><summary>ScarlettFactory.tla</summary>\n\n```tla\n{open(f'{B}/ScarlettFactory.tla').read().rstrip()}\n```\n\n</details>\n")
app.append("<details><summary>ScarlettHTTP configuration (generated per family by http/mkcfg.sh)</summary>\n\n```text\n"
           + open(f"{B}/http/example-family-23-contract.cfg").read().rstrip() + "\n```\n\n</details>\n")
app.append(f"<details><summary>ScarlettHTTP.tla</summary>\n\n```tla\n{open(f'{B}/ScarlettHTTP.tla').read().rstrip()}\n```\n\n</details>\n")
out = body + "\n".join(app) + "\n"
open(f"{B}/ScarlettFactory.md", "w").write(out)
print("wrote", len(out), "bytes; v3 links left:", len(left))
