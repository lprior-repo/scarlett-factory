"""Generate ScarlettHTTP.tla, the HTTP contract model covering every operation.

The model checks one resource family at a time: a leaf resource node and its ancestors,
plus every operation acting on those nodes. Family 1 is the root node, which holds the
operations that act on no addressable resource.

Modes
  contract  the behavior Scarlett must implement. Every family must pass.
  asbuilt   the behavior classified from the handlers at 42db5275. Failures here are the
            implementation gaps, reproduced by TLC.
"""
import json
import re
import sys
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parent.parent
HTTP = ROOT / "http"
T = yaml.safe_load(open(HTTP / "ops_table.yaml"))
ops, nodes, parent, static, children = T["ops"], T["nodes"], T["parent"], set(T["static"]), T["children"]
if any(op["idx"] != index for index, op in enumerate(ops, 1)):
    raise ValueError("operation indices must match the one-based ScarlettHTTP Ops tuple")
REVISION = "42db5275b5b7662dad856f82d5b56b9e70ce7832"
OUTDIR = Path(sys.argv[1]) if len(sys.argv) > 1 else HTTP
OUTDIR.mkdir(parents=True, exist_ok=True)


def s(x):
    return '"' + x.replace("\\", "\\\\").replace('"', '\\"') + '"'


def tset(xs):
    return "{" + ", ".join(xs) + "}"


def ancestors(n):
    out = []
    while parent.get(n, "/") != "/":
        n = parent[n]
        out.append(n)
    return out


leaves = sorted(n for n in nodes if not children.get(n))
families = [[]] + [sorted([n] + ancestors(n)) for n in leaves]  # family 1 = root operations
declared_cascade = {
    o["idx"] for o in ops if o["deletes"] and (
        set(o["cascade_declared"]) - {"reference"}
        or (not o["cascade_declared"] and "cascade_delete" in o["effects"])
    )
}


def op_record(o):
    fields = [
        ("id", s(o["id"])), ("method", s(o["method"])), ("path", s(o["path"])), ("node", s(o["node"])),
        ("kind", s(o["kind"])), ("mutates", "TRUE" if o["mutates"] else "FALSE"),
        ("gate", s(o["contract_gate"])), ("builtGate", s(o["gate"])),
        ("idem", s(o["idem"])), ("creates", "TRUE" if o["creates"] else "FALSE"),
        ("deletes", "TRUE" if o["deletes"] else "FALSE"), ("updates", "TRUE" if o["updates"] else "FALSE"),
        ("external", "TRUE" if o["external"] else "FALSE"), ("enqueue", "TRUE" if o["enqueue"] else "FALSE"),
        ("stream", "TRUE" if o["stream"] else "FALSE"), ("avail", s(o["avail"])),
        ("builtCascade", "TRUE" if o["idx"] in declared_cascade else "FALSE"),
        ("purge", "TRUE" if o.get("purge") else "FALSE"),
        ("builtDDL", "TRUE" if o.get("built_ddl") else "FALSE"),
        ("builtIdem", s(o["built_idem"])),
    ]
    return "[" + ", ".join(f"{k} |-> {v}" for k, v in fields) + "]"


lines = []
w = lines.append
w("---------------------------- MODULE ScarlettHTTP ----------------------------")
w("EXTENDS Naturals, FiniteSets, Sequences, TLC")
w("\\* HTTP contract for every operation of the Scarlett server. Generated from the")
w("\\* endpoint classification at the implementation baseline. Do not edit by hand:")
w("\\* change the classification and regenerate. Run one family per configuration.")
w("CONSTANTS Family, Mode, Fault")
w(f'Revision == {s(REVISION)}')
w("Ops == <<")
w(",\n".join("  " + op_record(o) for o in ops))
w("  >>")
w("OpIds == 1..Len(Ops)")
w("Nodes == " + tset(s(n) for n in nodes))
w("ParentOf == [n \\in Nodes |-> CASE " + "\n    [] ".join(f"n = {s(n)} -> {s(parent[n])}" for n in nodes) + "]")
w("AncestorsOf == [n \\in Nodes |-> CASE " + "\n    [] ".join(f"n = {s(n)} -> {tset(s(a) for a in ancestors(n))}" for n in nodes) + "]")
w("Static == " + tset(s(n) for n in sorted(static)))
w("Views == " + tset(s(n) for n in T["views"]))
w("Archival == " + tset(s(n) for n in T["archival"]))
w("Families == <<")
w(",\n".join("  " + tset(s(n) for n in f) for f in families))
w("  >>")
w("""
ASSUME Family \\in 1..Len(Families) /\\ Mode \\in {"contract","asbuilt"}
ASSUME \\A o \\in OpIds : Ops[o].node = "/" \\/ Ops[o].node \\in Nodes
ASSUME \\A n \\in Nodes : ParentOf[n] = "/" \\/ ParentOf[n] \\in Nodes
\\* The resource tree is acyclic and ancestors agree with parents.
ASSUME \\A n \\in Nodes : /\\ n \\notin AncestorsOf[n]
                           /\\ (ParentOf[n] = "/" \\/ (ParentOf[n] \\in AncestorsOf[n] /\\ AncestorsOf[n] = {ParentOf[n]} \\cup AncestorsOf[ParentOf[n]]))
\\* Contract gate: every mutating operation passes the local-caller gate unless it is
\\* auth bootstrap or a signed webhook.
ASSUME \\A o \\in OpIds : Ops[o].mutates /\\ Ops[o].gate = "public" =>
          Ops[o].path \\in {"/api/auth/logout","/api/auth/refresh","/api/auth/credentials/sign-in","/api/auth/credentials/sign-up"}

FamNodes == Families[Family]
FamOps == IF Family = 1 THEN {o \\in OpIds : Ops[o].node = "/"} ELSE {o \\in OpIds : Ops[o].node \\in FamNodes}
RidOps == {o \\in FamOps : Ops[o].idem = "request_id" /\\ Ops[o].mutates}
Callers(o) == IF Ops[o].builtGate = "signature" \\/ Ops[o].gate = "signature"
              THEN {"local", "remote", "signed"} ELSE {"local", "remote"}
\\* Two request IDs exercise both replay (same ID) and distinct sequential requests (new ID).
Rids == {1, 2}
\\* Bounded exploration: enough calls to create the family's chain, then repeat an operation.
MaxSteps == Cardinality(FamNodes \\ Static) + 3
MaxStreams == 2
Cap == 2
Min(a, b) == IF a < b THEN a ELSE b
Desc(n) == {m \\in FamNodes : n \\in AncestorsOf[m]}
\\* Implicit resources (no create operation) exist whenever their parent exists.
Implicit(n) == {m \\in FamNodes \\cap Static : n \\in AncestorsOf[m] /\\
                  \\A a \\in AncestorsOf[m] \\ (AncestorsOf[n] \\cup {n}) : a \\in Static}
Tags == {"readMutated", "deniedMutated", "unavailableServed", "retiredServed", "replayMutated", "orphanCreated",
         "ungatedMutation", "naturalDuplicated"}
Bootstrap == {"/api/auth/logout", "/api/auth/refresh", "/api/auth/credentials/sign-in", "/api/auth/credentials/sign-up"}

VARIABLES live, val, seen, ext, streams, queue, feature, viol, steps
vars == <<live, val, seen, ext, streams, queue, feature, viol, steps>>
store == <<live, val, seen, ext, streams, queue>>

Init ==
  /\\ live = [n \\in FamNodes |-> IF n \\in Static /\\ AncestorsOf[n] \\subseteq Static THEN 1 ELSE 0]
  /\\ val = [n \\in FamNodes \\cup {"/"} |-> 0]
  /\\ seen = {}
  /\\ ext = [op |-> 0, st |-> "idle", sends |-> 0]
  /\\ streams = 0 /\\ queue = 0
  /\\ feature \\in BOOLEAN
  /\\ viol = {} /\\ steps = 0
  /\\ \\A o \\in FamOps : TLCSet(o, FALSE)

\\* Views hold no state: a view exists exactly when its parent does.
RECURSIVE Live(_)
Live(n) == IF n = "/" THEN TRUE
           ELSE IF n \\in Views THEN Live(ParentOf[n])
           ELSE n \\in FamNodes /\\ live[n] > 0
Gate(o) == CASE Fault = "open-gate" -> "public"
             [] Mode = "contract" -> Ops[o].gate
             [] OTHER -> Ops[o].builtGate
Admitted(o, who) == CASE Gate(o) = "public" -> TRUE
                      [] Gate(o) = "signature" -> who \\in {"local", "signed"}
                      [] OTHER -> who = "local"
Available(o) == CASE Ops[o].avail = "retired" -> Fault = "retired-serves"
                  [] Ops[o].avail = "always" -> TRUE
                  [] OTHER -> feature \\/ Fault = "unavailable-serves"
Target(o) == Ops[o].node
Ready(o) == IF Ops[o].kind \\in {"create", "list"}
            THEN (Target(o) = "/" \\/ Live(ParentOf[Target(o)]) \\/ Fault = "orphan-create")
            ELSE Live(Target(o))
\\* A natural-key or idempotent create is an upsert on its key: it never adds a second instance.
Natural(o) == Ops[o].creates /\\ Ops[o].idem \\in {"natural_key", "idempotent"} /\\ Fault # "duplicate-natural"
Cascades(o) == IF Mode = "contract" THEN Fault # "no-cascade" ELSE Ops[o].builtCascade
\\* As built, a few operations keep a request key only while the earlier effect is active (IMP-015).
KeepsRequestId(o) == Mode = "contract" \\/ Ops[o].builtIdem = "request_id"
Replay(o, rid) == o \\in RidOps /\\ <<o, rid>> \\in seen /\\ KeepsRequestId(o) /\\ Fault # "rid-twice"
StreamFull == streams >= MaxStreams /\\ Fault # "stream-unbounded"

NewLive(o) ==
  LET n == Target(o) IN
  IF n = "/" THEN live
  ELSE IF Ops[o].deletes /\\ live[n] > 0 THEN
    LET left == live[n] - 1 IN
    [m \\in FamNodes |-> IF m = n THEN left
                        ELSE IF left = 0 /\\ Cascades(o) /\\ m \\in Desc(n)
                                /\\ (m \\notin Archival \\/ Ops[o].purge) THEN 0 ELSE live[m]]
  ELSE IF Ops[o].creates THEN
    [m \\in FamNodes |-> IF m = n THEN (IF Natural(o) /\\ live[m] > 0 THEN live[m] ELSE Min(Cap, live[m] + 1))
                        ELSE IF m \\in Implicit(n) /\\ live[m] = 0 THEN 1 ELSE live[m]]
  ELSE live
\\* val["/"] is the state of the family's root: settings, registries and schema that belong to no resource.
Writes(o) == Ops[o].mutates \\/ (Fault = "read-mutates" /\\ Ops[o].kind \\in {"read", "list"})
\\* As built, some reads create tables or indexes on first use (IMP-012). The contract keeps reads pure.
SchemaWrite(o) == Mode = "asbuilt" /\\ Ops[o].builtDDL
\\* A request-keyed write adds a new effect each time it is not replayed, so it counts.
Bump(v, n, o) == [v EXCEPT ![n] = IF Ops[o].idem \\in {"idempotent", "natural_key"} /\\ Ops[o].kind # "read"
                                  THEN 1 ELSE Min(Cap, @ + 1)]
NewVal(o) ==
  LET n == Target(o)
      v0 == IF n = "/" THEN (IF Writes(o) THEN Bump(val, "/", o) ELSE val)
            ELSE IF Ops[o].deletes /\\ live[n] = 1 THEN [val EXCEPT ![n] = 0]
            ELSE IF Writes(o) /\\ ~Ops[o].creates /\\ ~Ops[o].deletes THEN Bump(val, n, o)
            ELSE val
  IN IF SchemaWrite(o) THEN [v0 EXCEPT !["/"] = 1] ELSE v0

Changed == live' # live \\/ val' # val \\/ seen' # seen \\/ ext' # ext \\/ streams' # streams \\/ queue' # queue

Blocked(o) == Fault = "block-op" /\\ o = CHOOSE x \\in FamOps : \\A y \\in FamOps : x <= y
Serve(o, who, rid) ==
  /\\ IF Replay(o, rid)
     THEN UNCHANGED store
     ELSE /\\ live' = NewLive(o)
          /\\ val' = NewVal(o)
          /\\ seen' = IF o \\in RidOps THEN seen \\cup {<<o, rid>>} ELSE seen
          /\\ ext' = IF Ops[o].external /\\ ext.op = 0 THEN [op |-> o, st |-> "intent", sends |-> 0] ELSE ext
          /\\ streams' = IF Ops[o].stream THEN streams + 1 ELSE streams
          /\\ queue' = IF Ops[o].enqueue THEN Min(Cap, queue + 1) ELSE queue
  /\\ TLCSet(o, TRUE)

Refuse(o) ==
  IF Fault = "denied-writes" /\\ Ops[o].mutates
  THEN /\\ live' = NewLive(o) /\\ val' = NewVal(o) /\\ UNCHANGED <<seen, ext, streams, queue>>
  ELSE UNCHANGED store

Served(o, who) == /\\ Admitted(o, who) /\\ Available(o) /\\ Ready(o) /\\ ~Blocked(o)
                  /\\ ~(Ops[o].stream /\\ StreamFull)
                  /\\ ~(Ops[o].external /\\ ext.op # 0)
Call(o, who, rid) ==
  /\\ steps < MaxSteps /\\ steps' = steps + 1
  /\\ IF Served(o, who)
     THEN Serve(o, who, rid)
     ELSE Refuse(o)
  /\\ UNCHANGED feature
  /\\ viol' = viol \\cup
       {t \\in Tags :
          \\/ t = "readMutated" /\\ Ops[o].kind \\in {"read", "list"} /\\ Changed
          \\/ t = "deniedMutated" /\\ ~Served(o, who) /\\ Changed
          \\/ t = "unavailableServed" /\\ Ops[o].avail \\notin {"always", "retired"} /\\ ~feature /\\ Served(o, who)
          \\/ t = "retiredServed" /\\ Ops[o].avail = "retired" /\\ Served(o, who)
          \\/ t = "replayMutated" /\\ o \\in RidOps /\\ <<o, rid>> \\in seen /\\ (live' # live \\/ val' # val \\/ ext' # ext \\/ streams' # streams \\/ queue' # queue)
          \\/ t = "naturalDuplicated" /\\ Ops[o].creates /\\ Ops[o].idem \\in {"natural_key", "idempotent"} /\\ Target(o) # "/"
                /\\ live[Target(o)] > 0 /\\ live'[Target(o)] > live[Target(o)]
          \\/ t = "ungatedMutation" /\\ who = "remote" /\\ Served(o, who) /\\ Changed /\\ Ops[o].path \\notin Bootstrap
          \\/ t = "orphanCreated" /\\ Ops[o].creates /\\ Target(o) # "/" /\\ ~Live(ParentOf[Target(o)]) /\\ live' # live}

Send == /\\ ext.st = "intent"
        /\\ ext' = [ext EXCEPT !.st = "sent", !.sends = @ + 1]
        /\\ UNCHANGED <<live, val, seen, streams, queue, feature, viol, steps>>
LoseReply == /\\ ext.st = "intent"
             /\\ ext' = [ext EXCEPT !.st = "lost", !.sends = @ + 1]
             /\\ UNCHANGED <<live, val, seen, streams, queue, feature, viol, steps>>
Reconcile == /\\ ext.st \\in {"sent", "lost"} /\\ Fault # "stuck-reconcile"
             /\\ ext' = IF ext.st = "lost" /\\ Fault = "resend"
                        THEN [ext EXCEPT !.st = "intent"]
                        ELSE [op |-> 0, st |-> "idle", sends |-> 0]
             /\\ UNCHANGED <<live, val, seen, streams, queue, feature, viol, steps>>
Close == /\\ streams > 0 /\\ streams' = streams - 1
         /\\ UNCHANGED <<live, val, seen, ext, queue, feature, viol, steps>>
Drain == /\\ queue > 0 /\\ queue' = queue - 1
         /\\ UNCHANGED <<live, val, seen, ext, streams, feature, viol, steps>>

Done == steps = MaxSteps /\\ UNCHANGED vars
Next == \\/ \\E o \\in FamOps : \\E who \\in Callers(o), rid \\in Rids : Call(o, who, rid)
        \\/ Send \\/ LoseReply \\/ Reconcile \\/ Close \\/ Drain \\/ Done
Spec == Init /\\ [][Next]_vars /\\ WF_vars(Send \\/ LoseReply) /\\ WF_vars(Reconcile)

\\* ---------------- Invariants every operation must satisfy ----------------
HTypeOK == /\\ live \\in [FamNodes -> 0..Cap] /\\ val \\in [FamNodes \\cup {"/"} -> 0..Cap]
           /\\ streams \\in 0..MaxStreams + 1 /\\ queue \\in 0..Cap
HReadsPure == "readMutated" \\notin viol
HRefusalHasNoEffect == "deniedMutated" \\notin viol
HUnavailableHasNoEffect == "unavailableServed" \\notin viol /\\ "retiredServed" \\notin viol
HRequestIdOnce == "replayMutated" \\notin viol
HMutationsGated == "ungatedMutation" \\notin viol
HNoOrphans == "orphanCreated" \\notin viol /\\
              \\A n \\in FamNodes \\ (Views \\cup Archival) : live[n] > 0 => Live(ParentOf[n])
HNaturalKeyUnique == "naturalDuplicated" \\notin viol
HExternalAtMostOnce == ext.sends <= 1
HStreamsBounded == streams <= MaxStreams
\\* Liveness: every external intent is eventually reconciled.
HExternalResolves == ext.st # "idle" ~> ext.st = "idle"
\\* Reachability: every available operation in the family succeeds in some reachable state.
HEveryOperationServes == \\A o \\in FamOps : Ops[o].avail = "retired" \\/ TLCGet(o) = TRUE
=============================================================================
""")
open(OUTDIR / "ScarlettHTTP.tla", "w").write("\n".join(lines))
with (OUTDIR / "families.yaml").open("w", encoding="utf-8") as catalog:
    yaml.safe_dump({"families": families}, catalog, sort_keys=False, indent=1, allow_unicode=True)
print("families", len(families), "declared cascades", len(declared_cascade))
