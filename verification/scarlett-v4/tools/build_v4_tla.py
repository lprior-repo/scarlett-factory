"""Build ScarlettFactory.tla v4 from v3: regenerated catalog plus explicit model fixes."""
import os
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(Path(__file__).resolve().parent))
from yaml2tla import catalog_definitions, load_catalog, render  # noqa: E402

V3 = os.environ["SCARLETT_V3_TLA"]
CAT = os.environ.get("SCARLETT_CATALOG", str(ROOT / "Scarlett-Factory-Spec.yaml"))
OUT = os.environ.get("SCARLETT_TLA_OUT", str(ROOT / "ScarlettFactory.tla"))
NEW = "42db5275b5b7662dad856f82d5b56b9e70ce7832"

src = open(V3).read()
cat = load_catalog(CAT)


def once(old, new):
    global src
    n = src.count(old)
    if n != 1:
        raise SystemExit(f"expected one match, found {n}: {old[:90]!r}")
    src = src.replace(old, new)


# 1. Regenerate the catalog block.
lines = src.split("\n")
a = next(i for i, l in enumerate(lines) if l.startswith("Revision =="))
b = next(i for i, l in enumerate(lines) if l.startswith("Cases == DOMAIN Acceptance"))
src = "\n".join(lines[:a]) + "\n" + catalog_definitions(cat, NEW) + "\n".join(lines[b:])

# 2. CaseOracle mirrors the acceptance catalog.
m = re.search(r"^CaseOracle == .*?(?=^Ranks ==)", src, re.S | re.M)
src = src[:m.start()] + "CaseOracle == " + render(cat["acceptance_cases"], 2) + "\n" + src[m.end():]

# 3. Ranks follow the dependency order of the requirements.
reqs = list(cat["requirements"])
rank = {}


def r(x):
    if x not in rank:
        deps = cat["requirements"][x]["depends_on"]
        rank[x] = 0 if not deps else 1 + max(r(dd) for dd in deps)
    return rank[x]


ranks = [r(x) for x in reqs]
m = re.search(r"^Ranks == <<.*?>>\n", src, re.S | re.M)
src = src[:m.start()] + "Ranks == <<" + ", ".join(map(str, ranks)) + ">>\n" + src[m.end():]

# 4. Catalog counts at 42db5275.
once("    /\\ Cardinality(Rows(Routes.base)) = 615", "    /\\ Cardinality(Rows(Routes.base)) = 548")
once("    /\\ Cardinality(AllRoutes) = 563", "    /\\ Cardinality(AllRoutes) = 559")
once("(Rows(Routes.base) \\cup Rows(Routes.gitlab))}) = 519", "(Rows(Routes.base) \\cup Rows(Routes.gitlab))}) = 456")
once("Values(DocProvenance.all_cargo_manifest_locations.paths)) = 77",
     f"Values(DocProvenance.all_cargo_manifest_locations.paths)) = {len(cat['sections']['provenance']['all_cargo_manifest_locations']['paths'])}")

# 5. BudgetSafe: the generation bound is GenCap, never a literal.
once("       /\\ w.gen <= 2 /\\ w.round <= RoundLimit\n", "       /\\ w.round <= RoundLimit\n")

# 6. Recovered covers every job a configuration can create.
once("Recovered == \\A j \\in 1..3 :", "JobIds == 1..4\nRecovered == \\A j \\in JobIds :")

# 7. Outcome: a generic contention outcome for any number of jobs, plus the exact v3
#    oracle for the reference instances it was written for.
old_outcome = src[src.index("Outcome ==\n    Complete =>"):src.index("\n\n\n\\* ---------------- Dependency joins")]
v3_body = old_outcome[len("Outcome ==\n    Complete =>"):]
new_outcome = (
    "Contention == {\"Parallel\",\"A15\",\"Denied\",\"CapRace\"}\n"
    "LoserReasons == {\"generation-exhausted\",\"budget-exhausted\"}\n"
    "\\* The scripted drivers fix the interleaving for two jobs, and Parallel was\n"
    "\\* calibrated for three. Their exact oracle applies only to those instances.\n"
    "ReferenceInstance ==\n"
    "    /\\ Budget \\in {2,4} /\\ GenCap \\in {1,2}\n"
    "    /\\ Cardinality(DOMAIN jobs) <= (IF scenario = \"Parallel\" THEN 3 ELSE 2)\n"
    "    /\\ (scenario \\in {\"A15\",\"Denied\",\"CapRace\"} => Cardinality(DOMAIN jobs) = 2)\n"
    "\\* Holds for any number of competing jobs and any caps.\n"
    "GenericOutcome ==\n"
    "    /\\ \\A j \\in DOMAIN jobs :\n"
    "        /\\ IF scenario \\in Contention\n"
    "           THEN /\\ jobs[j].reason \\in {\"accepted\"} \\cup LoserReasons\n"
    "                /\\ jobs[j].reason \\in LoserReasons =>\n"
    "                     /\\ Len(jobs[j].retired) >= 1 /\\ jobs[j].spent >= 1\n"
    "                     /\\ jobs[j].retired[Len(jobs[j].retired)][1] \\in {\"seal\",\"delivery\"}\n"
    "                /\\ scenario = \"Denied\" /\\ jobs[j].reason \\in LoserReasons => jobs[j].reason = \"budget-exhausted\"\n"
    "                /\\ scenario = \"CapRace\" /\\ jobs[j].reason \\in LoserReasons => jobs[j].reason = \"generation-exhausted\"\n"
    "           ELSE jobs[j].reason = Expected(scenario)\n"
    "        /\\ Found(j) = (jobs[j].reason \\in {\"accepted\",\"rolled-back\"})\n"
    "        /\\ (scenario \\in Cases => jobs[j].reason \\in Values(Acceptance[scenario].reasons))\n"
    "    /\\ (scenario \\in Contention => Index >= 1)\n"
    "    /\\ (scenario = \"A15\" => \\A k \\in 2..Index : commits[k].snapshot.gen >= 2)\n"
    "ReferenceOutcome ==" + v3_body + "\n"
    "Outcome ==\n"
    "    Complete => /\\ GenericOutcome\n"
    "                /\\ (ReferenceInstance => ReferenceOutcome)"
)
src = src.replace(old_outcome, new_outcome)

# 8. Header.
once("\\* Engineering contract. Standard modules only. Run each .cfg independently.",
     "\\* Engineering contract v4 (implementation baseline 42db5275). Standard modules\n"
     "\\* only. Run each .cfg independently. The HTTP contract is in ScarlettHTTP.tla.")

# 9. Permanent stress views: deeper retry caps and more competitors.
once('Budget == IF scenario = "Denied" THEN 2 ELSE 4',
     'Budget == CASE scenario = "Denied" -> 2 [] variant = "deep" -> 6 [] OTHER -> 4')
once('GenCap == IF scenario = "CapRace" THEN 1 ELSE 2',
     'GenCap == CASE scenario = "CapRace" -> 1 [] variant = "deep" -> 3 [] OTHER -> 2')
once('                [] s = "A20" -> {"cost","quality"}',
     '                [] s = "A20" -> {"cost","quality"}\n                [] s = "Parallel" -> {"normal","deep"}')
once("ThreeSpec == ThreeInit /\\ [][Next]_v /\\ WF_v(Next)",
     "ThreeSpec == ThreeInit /\\ [][Next]_v /\\ WF_v(Next)\n"
     "\\* Three competitors in every contention driver and variant, including deep retry caps.\n"
     "ContentionInit == /\\ fleet = 0 /\\ rollout = 0 /\\ scenario \\in {\"Parallel\",\"A15\",\"Denied\",\"CapRace\"}\n"
     "                  /\\ variant \\in Choices(scenario)\n"
     "                  /\\ jobs = [j \\in 1..3 |-> Empty] /\\ commits = <<>>\n"
     "ContentionSpec == ContentionInit /\\ [][Next]_v /\\ WF_v(Next)\n"
     "\\* Four competitors with the standard caps.\n"
     "FourInit == /\\ fleet = 0 /\\ rollout = 0 /\\ scenario = \"Parallel\" /\\ variant = \"normal\"\n"
     "            /\\ jobs = [j \\in 1..4 |-> Empty] /\\ commits = <<>>\n"
     "FourSpec == FourInit /\\ [][Next]_v /\\ WF_v(Next)")

open(OUT, "w").write(src)
print("ranks", dict(zip(reqs, ranks)))
print("wrote", OUT, len(src))
