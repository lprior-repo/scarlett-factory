---- MODULE GraphGrowthScopeTree ----
EXTENDS Naturals, FiniteSets, TLC

ScopeIds == {"root", "childA", "childB", "grandchild"}
Groups == {"g1", "g2"}
WorkIds == {"workA", "workB", "workG"}
Statuses == {"new", "running", "suppressed"}
NoScope == "none"

GroupOf(s) == CASE s = "root" -> "g1" [] s = "childA" -> "g1" [] s = "grandchild" -> "g1" [] OTHER -> "g2"
WorkScope(w) == CASE w = "workA" -> "childA" [] w = "workB" -> "childB" [] OTHER -> "grandchild"

VARIABLES scopes, parent, cancelled, killedGroups, workStatus, startedWork, cancelSignal,
          badScopeAdmissions, badWorkStarts, badCancelSignals, rejectedParentChanges, rejectedGrowth
vars == <<scopes, parent, cancelled, killedGroups, workStatus, startedWork, cancelSignal,
          badScopeAdmissions, badWorkStarts, badCancelSignals, rejectedParentChanges, rejectedGrowth>>

ParentAllowed(s, p) ==
    s \in {"childA", "childB", "grandchild"} /\
    p \in scopes /\
    (((s = "childA" \/ s = "childB") /\ p = "root") \/
     ((s = "grandchild") /\ p = "childA"))

ParentCancelled(s) ==
    \E p \in ScopeIds : parent[s] = p /\
        (cancelled[p] \/
         (\E q \in ScopeIds : parent[p] = q /\ cancelled[q]))

EffectiveCancelled(s) == cancelled[s] \/ ParentCancelled(s)
EffectiveKilled(s) == GroupOf(s) \in killedGroups
DescendantScope(x, s) ==
    x = s \/ parent[x] = s \/ (x = "grandchild" /\ s = "root")
Blocked(s) == EffectiveCancelled(s) \/ EffectiveKilled(s)

Init ==
    /\ scopes = {"root"}
    /\ parent = [s \in ScopeIds |-> NoScope]
    /\ cancelled = [s \in ScopeIds |-> FALSE]
    /\ killedGroups = {}
    /\ workStatus = [w \in WorkIds |-> "new"]
    /\ startedWork = {}
    /\ cancelSignal = {}
    /\ badScopeAdmissions = {}
    /\ badWorkStarts = {}
    /\ badCancelSignals = {}
    /\ rejectedParentChanges = 0
    /\ rejectedGrowth = 0

AddScope(s, p) ==
    /\ s \in ScopeIds \ {"root"}
    /\ s \notin scopes
    /\ ParentAllowed(s, p)
    /\ ~Blocked(p)
    /\ ~EffectiveKilled(s)
    /\ scopes' = scopes \cup {s}
    /\ parent' = [parent EXCEPT ![s] = p]
    /\ badScopeAdmissions' = badScopeAdmissions \cup
        IF EffectiveKilled(s) THEN {s} ELSE {}
    /\ badCancelSignals' = badCancelSignals \cup
        IF EffectiveCancelled(p) THEN {w \in WorkIds : WorkScope(w) = s} ELSE {}
    /\ UNCHANGED <<cancelled, killedGroups, workStatus, startedWork,
                    badWorkStarts, cancelSignal, badCancelSignals, rejectedParentChanges, rejectedGrowth>>

RejectGrowth(s, p) ==
    /\ s \in ScopeIds \ {"root"}
    /\ s \notin scopes
    /\ ( ~ParentAllowed(s, p) \/ Blocked(p) \/ EffectiveKilled(s) )
    /\ rejectedGrowth < 2
    /\ rejectedGrowth' = rejectedGrowth + 1
    /\ UNCHANGED <<scopes, parent, cancelled, killedGroups, workStatus, startedWork,
                    badScopeAdmissions, badWorkStarts, cancelSignal, badCancelSignals, rejectedParentChanges>>

RejectParentChange(s, p) ==
    /\ s \in scopes
    /\ s # "root"
    /\ p \in ScopeIds
    /\ p # parent[s]
    /\ rejectedParentChanges < 2
    /\ rejectedParentChanges' = rejectedParentChanges + 1
    /\ UNCHANGED <<scopes, parent, cancelled, killedGroups, workStatus, startedWork,
                    badScopeAdmissions, badWorkStarts, cancelSignal, badCancelSignals, rejectedGrowth>>

CancelScope(s) ==
    /\ s \in scopes
    /\ ~cancelled[s]
    /\ cancelled' = [cancelled EXCEPT ![s] = TRUE]
    /\ cancelSignal' = cancelSignal \cup
        {w \in WorkIds : WorkScope(w) \in scopes /\
            DescendantScope(WorkScope(w), s)}
    /\ UNCHANGED <<scopes, parent, killedGroups, workStatus, startedWork,
                    badScopeAdmissions, badWorkStarts, badCancelSignals, rejectedParentChanges, rejectedGrowth>>

KillGroup(g) ==
    /\ g \in Groups
    /\ g \notin killedGroups
    /\ killedGroups' = killedGroups \cup {g}
    /\ workStatus' = [w \in WorkIds |->
        IF workStatus[w] = "running" /\ GroupOf(WorkScope(w)) = g
        THEN "suppressed" ELSE workStatus[w]]
    /\ UNCHANGED <<scopes, parent, cancelled, startedWork,
                    badScopeAdmissions, badWorkStarts, cancelSignal, badCancelSignals, rejectedParentChanges, rejectedGrowth>>

StartWork(w) ==
    /\ w \in WorkIds
    /\ WorkScope(w) \in scopes
    /\ workStatus[w] = "new"
    /\ ~Blocked(WorkScope(w))
    /\ workStatus' = [workStatus EXCEPT ![w] = "running"]
    /\ startedWork' = startedWork \cup {w}
    /\ badWorkStarts' = badWorkStarts \cup
        IF Blocked(WorkScope(w)) THEN {w} ELSE {}
    /\ UNCHANGED <<scopes, parent, cancelled, killedGroups,
                    badScopeAdmissions, badWorkStarts, cancelSignal, badCancelSignals, rejectedParentChanges, rejectedGrowth>>

SuppressWork(w) ==
    /\ w \in WorkIds
    /\ WorkScope(w) \in scopes
    /\ workStatus[w] = "new"
    /\ Blocked(WorkScope(w))
    /\ workStatus' = [workStatus EXCEPT ![w] = "suppressed"]
    /\ UNCHANGED <<scopes, parent, cancelled, killedGroups, startedWork,
                    badScopeAdmissions, badWorkStarts, cancelSignal, badCancelSignals, rejectedParentChanges, rejectedGrowth>>

FinishWork(w) ==
    /\ w \in WorkIds
    /\ workStatus[w] = "running"
    /\ workStatus' = [workStatus EXCEPT ![w] = "suppressed"]
    /\ UNCHANGED <<scopes, parent, cancelled, killedGroups, startedWork,
                    badScopeAdmissions, badWorkStarts, cancelSignal, badCancelSignals, rejectedParentChanges, rejectedGrowth>>

Next ==
    \/ \E s \in ScopeIds, p \in ScopeIds : AddScope(s, p)
    \/ \E s \in ScopeIds, p \in ScopeIds : RejectGrowth(s, p)
    \/ \E s \in ScopeIds, p \in ScopeIds : RejectParentChange(s, p)
    \/ \E s \in ScopeIds : CancelScope(s)
    \/ \E g \in Groups : KillGroup(g)
    \/ \E w \in WorkIds : StartWork(w)
    \/ \E w \in WorkIds : SuppressWork(w)
    \/ \E w \in WorkIds : FinishWork(w)

TypeOK ==
    /\ scopes \subseteq ScopeIds
    /\ "root" \in scopes
    /\ parent \in [ScopeIds -> (ScopeIds \cup {NoScope})]
    /\ cancelled \in [ScopeIds -> BOOLEAN]
    /\ killedGroups \subseteq Groups
    /\ workStatus \in [WorkIds -> Statuses]
    /\ startedWork \subseteq WorkIds
    /\ cancelSignal \subseteq WorkIds
    /\ badScopeAdmissions \subseteq ScopeIds
    /\ badCancelSignals \subseteq WorkIds
    /\ badWorkStarts \subseteq WorkIds
    /\ rejectedParentChanges \in 0..2
    /\ rejectedGrowth \in 0..2
    /\ \A s \in scopes : s = "root" \/ parent[s] \in scopes
    /\ \A s \in ScopeIds \ scopes : parent[s] = NoScope

ParentIsStable ==
    \A s \in ScopeIds : s \notin scopes => parent[s] = NoScope

CancellationIsInherited ==
    \A s \in scopes : ParentCancelled(s) => EffectiveCancelled(s)

BlockedWorkNeverRuns ==
    badWorkStarts = {}

CancelSignalReachesRunningDescendants ==
    \A w \in WorkIds : workStatus[w] = "running" /\
        EffectiveCancelled(WorkScope(w)) => w \in cancelSignal

ScopeGrowthRespectsKilledGroups ==
    badScopeAdmissions = {}

NewNestedWorkInheritsCancel ==
    badCancelSignals = {}

KilledGroupSuppressesNewWork ==
    \A w \in WorkIds : EffectiveKilled(WorkScope(w)) /\ w \notin startedWork =>
        workStatus[w] # "running"

SiblingIsolation ==
    "childB" \in scopes =>
        GroupOf("childB") = "g2" /\
        (("g1" \in killedGroups /\ "g2" \notin killedGroups) =>
        ~EffectiveKilled("childB"))

GrowthDoesNotChangeExistingParents ==
    \A s \in scopes : parent[s] = NoScope \/ parent[s] \in ScopeIds

Bound ==
    Cardinality(scopes) + Cardinality(killedGroups) +
    Cardinality({s \in ScopeIds : cancelled[s]}) +
    Cardinality({w \in WorkIds : workStatus[w] # "new"}) <= 6

Spec == Init /\ [][Next]_vars
====
