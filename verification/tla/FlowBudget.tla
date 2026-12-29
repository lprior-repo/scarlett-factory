---- MODULE FlowBudget ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Projects, Txns, UnitCost, ExternalSpend, MaxVersion, MaxBudget, BudgetA, BudgetB
Phases == {"idle", "pending", "rollback", "done", "lost"}
AllMembers == {"m1", "m2", "m3", "m4", "m5", "m6", "m7"}
Demand(t, p) == CASE t = "t1" /\ p = "a" -> 2
                  [] t = "t2" /\ p = "a" -> 2
                  [] t = "t3" /\ p = "b" -> 1
                  [] t = "t4" /\ p = "a" -> 1
                  [] t = "t4" /\ p = "b" -> 1
                  [] OTHER -> 0
Touched(t) == {p \in Projects : Demand(t, p) > 0}
CommittedMembers(p) == {m \in AllMembers : FALSE}

VARIABLES phase, snapRemaining, snapVersion, pending, remaining, version,
          accepted, rolledBack, ackLost, replayRejected, legacySpent,
          legacySpentTotal, rollbackReason
vars == <<phase, snapRemaining, snapVersion, pending, remaining, version,
           accepted, rolledBack, ackLost, replayRejected, legacySpent,
           legacySpentTotal, rollbackReason>>

Init ==
    /\ Projects # {} /\ Txns # {}
    /\ Projects = {"a", "b"} /\ Txns = {"t1", "t2", "t3", "t4"}
    /\ UnitCost \in Nat /\ UnitCost > 0 /\ ExternalSpend \in Nat
    /\ MaxVersion \in Nat /\ MaxBudget \in Nat
    /\ BudgetA > 0 /\ BudgetB > 0 /\ BudgetA <= MaxBudget /\ BudgetB <= MaxBudget
    /\ phase = [t \in Txns |-> "idle"]
    /\ snapRemaining = [t \in Txns |-> [p \in Projects |-> IF p = "a" THEN BudgetA ELSE BudgetB]]
    /\ snapVersion = [t \in Txns |-> [p \in Projects |-> 0]]
    /\ pending = [t \in Txns |-> [p \in Projects |-> 0]]
    /\ remaining = [p \in Projects |-> IF p = "a" THEN BudgetA ELSE BudgetB]
    /\ version = [p \in Projects |-> 0]
    /\ accepted = {} /\ rolledBack = {} /\ ackLost = {} /\ replayRejected = {}
    /\ legacySpent = [p \in Projects |-> 0] /\ legacySpentTotal = 0
    /\ rollbackReason = [t \in Txns |-> "none"]

Snapshot(t) ==
    /\ phase[t] = "idle"
    /\ snapRemaining' = [snapRemaining EXCEPT ![t] = remaining]
    /\ snapVersion' = [snapVersion EXCEPT ![t] = version]
    /\ phase' = [phase EXCEPT ![t] = "pending"]
    /\ UNCHANGED <<pending, remaining, version, accepted, rolledBack, ackLost,
                   replayRejected, legacySpent, legacySpentTotal, rollbackReason>>

ReserveBatch(t) ==
    /\ phase[t] = "pending" /\ pending[t] = [p \in Projects |-> 0]
    /\ pending' = [pending EXCEPT ![t] = [p \in Projects |-> Demand(t, p)]]
    /\ UNCHANGED <<phase, snapRemaining, snapVersion, remaining, version,
                   accepted, rolledBack, ackLost, replayRejected, legacySpent,
                   legacySpentTotal, rollbackReason>>

LegacySpend(p) ==
    /\ legacySpentTotal < ExternalSpend /\ remaining[p] > 0
    /\ legacySpent' = [legacySpent EXCEPT ![p] = @ + 1]
    /\ legacySpentTotal' = legacySpentTotal + 1
    /\ remaining' = [remaining EXCEPT ![p] = @ - 1]
    /\ version' = [version EXCEPT ![p] = @ + 1]
    /\ UNCHANGED <<phase, snapRemaining, snapVersion, pending, accepted,
                   rolledBack, ackLost, replayRejected, rollbackReason>>

SaveBatch(t) ==
    /\ phase[t] = "pending" /\ pending[t] # [p \in Projects |-> 0]
    /\ \A p \in Touched(t) : snapVersion[t][p] = version[p]
    /\ \A p \in Touched(t) : remaining[p] >= pending[t][p]
    /\ remaining' = [p \in Projects |-> remaining[p] - pending[t][p]]
    /\ version' = [p \in Projects |-> version[p] + IF pending[t][p] > 0 THEN 1 ELSE 0]
    /\ accepted' = accepted \cup {t}
    /\ phase' = [phase EXCEPT ![t] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, pending, rolledBack, ackLost,
                   replayRejected, legacySpent, legacySpentTotal, rollbackReason>>

RejectBatch(t) ==
    /\ phase[t] = "pending" /\ pending[t] # [p \in Projects |-> 0]
    /\ \/ ~\A p \in Touched(t) : snapVersion[t][p] = version[p]
       \/ ~\A p \in Touched(t) : remaining[p] >= pending[t][p]
    /\ phase' = [phase EXCEPT ![t] = "rollback"]
    /\ rollbackReason' = [rollbackReason EXCEPT ![t] =
          IF ~\A p \in Touched(t) : snapVersion[t][p] = version[p]
          THEN "stale-fence" ELSE "overlimit"]
    /\ UNCHANGED <<snapRemaining, snapVersion, pending, remaining, version,
                   accepted, rolledBack, ackLost, replayRejected,
                   legacySpent, legacySpentTotal>>

Rollback(t) ==
    /\ phase[t] = "rollback"
    /\ rolledBack' = rolledBack \cup {t}
    /\ phase' = [phase EXCEPT ![t] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, pending, remaining, version,
                   accepted, ackLost, replayRejected, legacySpent,
                   legacySpentTotal, rollbackReason>>

LoseAck(t) ==
    /\ phase[t] = "done" /\ t \in accepted /\ t \notin ackLost
    /\ ackLost' = ackLost \cup {t} /\ phase' = [phase EXCEPT ![t] = "lost"]
    /\ UNCHANGED <<snapRemaining, snapVersion, pending, remaining, version,
                   accepted, rolledBack, replayRejected, legacySpent,
                   legacySpentTotal, rollbackReason>>

RejectReplay(t) ==
    /\ phase[t] = "lost" /\ t \in accepted
    /\ replayRejected' = replayRejected \cup {t}
    /\ phase' = [phase EXCEPT ![t] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, pending, remaining, version,
                   accepted, rolledBack, ackLost, legacySpent, legacySpentTotal,
                   rollbackReason>>

Terminal == /\ \A t \in Txns : phase[t] = "done" /\ UNCHANGED vars

Next ==
    \/ \E t \in Txns : Snapshot(t)
    \/ \E t \in Txns : ReserveBatch(t)
    \/ \E p \in Projects : LegacySpend(p)
    \/ \E t \in Txns : SaveBatch(t)
    \/ \E t \in Txns : RejectBatch(t)
    \/ \E t \in Txns : Rollback(t)
    \/ \E t \in Txns : LoseAck(t)
    \/ \E t \in Txns : RejectReplay(t)
    \/ Terminal

TypeOK ==
    /\ phase \in [Txns -> Phases]
    /\ snapRemaining \in [Txns -> [Projects -> 0..MaxBudget]]
    /\ snapVersion \in [Txns -> [Projects -> 0..MaxVersion]]
    /\ pending \in [Txns -> [Projects -> 0..MaxBudget]]
    /\ remaining \in [Projects -> 0..MaxBudget]
    /\ version \in [Projects -> 0..MaxVersion]
    /\ accepted \subseteq Txns /\ rolledBack \subseteq Txns
    /\ ackLost \subseteq accepted /\ replayRejected \subseteq ackLost
    /\ accepted \cap rolledBack = {}
    /\ legacySpent \in [Projects -> 0..ExternalSpend]
    /\ legacySpentTotal \in 0..ExternalSpend
    /\ rollbackReason \in [Txns -> {"none", "stale-fence", "overlimit"}]

Conservation ==
    \A p \in Projects : remaining[p] + legacySpent[p] <= IF p = "a" THEN BudgetA ELSE BudgetB
AcceptedDemand(p) ==
    (IF "t1" \in accepted THEN Demand("t1", p) ELSE 0) +
    (IF "t2" \in accepted THEN Demand("t2", p) ELSE 0) +
    (IF "t3" \in accepted THEN Demand("t3", p) ELSE 0) +
    (IF "t4" \in accepted THEN Demand("t4", p) ELSE 0)
ExactConservation ==
    \A p \in Projects : remaining[p] + legacySpent[p] + AcceptedDemand(p) =
        IF p = "a" THEN BudgetA ELSE BudgetB
NoPartialBatch ==
    \A t \in accepted : \A p \in Projects : remaining[p] <= snapRemaining[t][p]
NoOverlimit == \A p \in Projects : remaining[p] >= 0
RollbackHasCause ==
    \A t \in rolledBack : rollbackReason[t] \in {"stale-fence", "overlimit"}
ReplayProtected == replayRejected \subseteq ackLost
VersionFence ==
    \A t \in accepted : \A p \in Touched(t) : version[p] > snapVersion[t][p]
Safety == /\ TypeOK /\ Conservation /\ ExactConservation /\ NoPartialBatch /\ NoOverlimit
         /\ RollbackHasCause /\ ReplayProtected /\ VersionFence
AnyCommit == accepted # {}
AnyRollback == rolledBack # {}
CrossProjectCommit == \E t \in accepted : Cardinality(Touched(t)) = 2
CombinedOverlimitRollback ==
    \E t \in rolledBack : rollbackReason[t] = "overlimit" /\ Cardinality({p \in Projects : Demand(t, p) > 0}) = 1
StaleFenceRollback ==
    \E t \in rolledBack : rollbackReason[t] = "stale-fence"
AnyReplayRejected == replayRejected # {}
AllDone == \A t \in Txns : phase[t] = "done"
Fair ==
    /\ \A t \in Txns : WF_vars(Snapshot(t))
    /\ \A t \in Txns : WF_vars(ReserveBatch(t))
    /\ \A t \in Txns : WF_vars(SaveBatch(t))
    /\ \A t \in Txns : WF_vars(RejectBatch(t))
    /\ \A t \in Txns : WF_vars(Rollback(t))
    /\ \A t \in Txns : WF_vars(LoseAck(t))
    /\ \A t \in Txns : WF_vars(RejectReplay(t))
Spec == Init /\ [][Next]_vars /\ Fair
Termination == <>AllDone
====
