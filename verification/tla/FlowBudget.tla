---- MODULE FlowBudget ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Runs, Budget, MaxAttempts, MaxWrites, MaxConflicts

Phases == {"snapshot", "local", "write", "ack", "lost", "rollback", "recompute", "done"}

VARIABLES phase, snapRemaining, snapVersion, localRemaining, attempts,
          remaining, version, accepted, ackKnown, writes, conflicts

vars == <<phase, snapRemaining, snapVersion, localRemaining, attempts,
           remaining, version, accepted, ackKnown, writes, conflicts>>

Init ==
    /\ Runs # {}
    /\ Budget \in Nat
    /\ MaxAttempts \in Nat
    /\ MaxWrites \in Nat
    /\ MaxConflicts \in Nat
    /\ Budget > 0
    /\ MaxAttempts > 0
    /\ MaxWrites >= Budget
    /\ MaxConflicts >= Cardinality(Runs)
    /\ phase = [r \in Runs |-> "snapshot"]
    /\ snapRemaining = [r \in Runs |-> Budget]
    /\ snapVersion = [r \in Runs |-> 0]
    /\ localRemaining = [r \in Runs |-> Budget]
    /\ attempts = [r \in Runs |-> 0]
    /\ remaining = Budget
    /\ version = 0
    /\ accepted = [r \in Runs |-> FALSE]
    /\ ackKnown = [r \in Runs |-> FALSE]
    /\ writes = 0
    /\ conflicts = 0

Snapshot(r) ==
    /\ r \in Runs
    /\ phase[r] = "snapshot"
    /\ snapRemaining' = [snapRemaining EXCEPT ![r] = remaining]
    /\ snapVersion' = [snapVersion EXCEPT ![r] = version]
    /\ localRemaining' = [localRemaining EXCEPT ![r] = remaining]
    /\ phase' = [phase EXCEPT ![r] = "local"]
    /\ UNCHANGED <<attempts, remaining, version, accepted, ackKnown, writes, conflicts>>

LocalAdmit(r) ==
    /\ r \in Runs
    /\ phase[r] = "local"
    /\ localRemaining[r] > 0
    /\ attempts[r] < MaxAttempts
    /\ localRemaining' = [localRemaining EXCEPT ![r] = @ - 1]
    /\ attempts' = [attempts EXCEPT ![r] = @ + 1]
    /\ phase' = [phase EXCEPT ![r] = "write"]
    /\ UNCHANGED <<snapRemaining, snapVersion, remaining, version, accepted, ackKnown, writes, conflicts>>

NoLocalBudget(r) ==
    /\ r \in Runs
    /\ phase[r] = "local"
    /\ localRemaining[r] = 0
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, localRemaining, attempts,
                   remaining, version, accepted, ackKnown, writes, conflicts>>

Exhausted(r) ==
    /\ r \in Runs
    /\ phase[r] = "local"
    /\ attempts[r] = MaxAttempts
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, localRemaining, attempts,
                   remaining, version, accepted, ackKnown, writes, conflicts>>

WriteSuccess(r) ==
    /\ r \in Runs
    /\ phase[r] = "write"
    /\ snapVersion[r] = version
    /\ remaining > 0
    /\ ~accepted[r]
    /\ remaining' = remaining - 1
    /\ version' = version + 1
    /\ accepted' = [accepted EXCEPT ![r] = TRUE]
    /\ writes' = writes + 1
    /\ phase' = [phase EXCEPT ![r] = "ack"]
    /\ UNCHANGED <<snapRemaining, snapVersion, localRemaining, attempts, ackKnown, conflicts>>

WriteConflict(r) ==
    /\ r \in Runs
    /\ phase[r] = "write"
    /\ snapVersion[r] # version
    /\ conflicts < MaxConflicts
    /\ phase' = [phase EXCEPT ![r] = "rollback"]
    /\ conflicts' = conflicts + 1
    /\ UNCHANGED <<snapRemaining, snapVersion, localRemaining, attempts,
                   remaining, version, accepted, ackKnown, writes>>

Rollback(r) ==
    /\ r \in Runs
    /\ phase[r] = "rollback"
    /\ localRemaining' = [localRemaining EXCEPT ![r] = snapRemaining[r]]
    /\ phase' = [phase EXCEPT ![r] = "recompute"]
    /\ UNCHANGED <<snapRemaining, snapVersion, attempts, remaining, version,
                   accepted, ackKnown, writes, conflicts>>

Recompute(r) ==
    /\ r \in Runs
    /\ phase[r] = "recompute"
    /\ snapRemaining' = [snapRemaining EXCEPT ![r] = remaining]
    /\ snapVersion' = [snapVersion EXCEPT ![r] = version]
    /\ localRemaining' = [localRemaining EXCEPT ![r] = remaining]
    /\ phase' = [phase EXCEPT ![r] = "local"]
    /\ UNCHANGED <<attempts, remaining, version, accepted, ackKnown, writes, conflicts>>

AckDelivered(r) ==
    /\ r \in Runs
    /\ phase[r] = "ack"
    /\ ackKnown' = [ackKnown EXCEPT ![r] = TRUE]
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, localRemaining, attempts,
                   remaining, version, accepted, writes, conflicts>>

AckLost(r) ==
    /\ r \in Runs
    /\ phase[r] = "ack"
    /\ phase' = [phase EXCEPT ![r] = "lost"]
    /\ UNCHANGED <<snapRemaining, snapVersion, localRemaining, attempts,
                   remaining, version, accepted, ackKnown, writes, conflicts>>

Reconcile(r) ==
    /\ r \in Runs
    /\ phase[r] = "lost"
    /\ accepted[r]
    /\ ackKnown' = [ackKnown EXCEPT ![r] = TRUE]
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, localRemaining, attempts,
                   remaining, version, accepted, writes, conflicts>>

Terminal ==
    /\ \A r \in Runs : phase[r] = "done"
    /\ UNCHANGED vars

Next ==
    \/ \E r \in Runs : Snapshot(r)
    \/ \E r \in Runs : LocalAdmit(r)
    \/ \E r \in Runs : NoLocalBudget(r)
    \/ \E r \in Runs : Exhausted(r)
    \/ \E r \in Runs : WriteSuccess(r)
    \/ \E r \in Runs : WriteConflict(r)
    \/ \E r \in Runs : Rollback(r)
    \/ \E r \in Runs : Recompute(r)
    \/ \E r \in Runs : AckDelivered(r)
    \/ \E r \in Runs : AckLost(r)
    \/ \E r \in Runs : Reconcile(r)
    \/ Terminal

TypeOK ==
    /\ phase \in [Runs -> Phases]
    /\ snapRemaining \in [Runs -> 0..Budget]
    /\ snapVersion \in [Runs -> 0..MaxWrites]
    /\ localRemaining \in [Runs -> 0..Budget]
    /\ attempts \in [Runs -> 0..MaxAttempts]
    /\ remaining \in 0..Budget
    /\ version \in 0..MaxWrites
    /\ accepted \in [Runs -> BOOLEAN]
    /\ ackKnown \in [Runs -> BOOLEAN]
    /\ writes \in 0..MaxWrites
    /\ conflicts \in 0..MaxConflicts

Conservation ==
    remaining + Cardinality({r \in Runs : accepted[r]}) = Budget

NoDuplicateAcceptance ==
    writes = Cardinality({r \in Runs : accepted[r]})

NoStaleWrite ==
    \A r \in Runs : phase[r] = "write" => ~accepted[r]

LocalBounds ==
    \A r \in Runs : localRemaining[r] <= snapRemaining[r]

AckConsistency ==
    \A r \in Runs : ackKnown[r] => accepted[r]

ExactLimits ==
    /\ writes <= MaxWrites
    /\ conflicts <= MaxConflicts
    /\ \A r \in Runs : attempts[r] <= MaxAttempts

Safety ==
    /\ TypeOK
    /\ Conservation
    /\ NoDuplicateAcceptance
    /\ NoStaleWrite
    /\ LocalBounds
    /\ AckConsistency
    /\ ExactLimits

AllDone == \A r \in Runs : phase[r] = "done"

Fair ==
    /\ \A r \in Runs : WF_vars(Snapshot(r))
    /\ \A r \in Runs : WF_vars(LocalAdmit(r))
    /\ \A r \in Runs : WF_vars(NoLocalBudget(r))
    /\ \A r \in Runs : WF_vars(Exhausted(r))
    /\ \A r \in Runs : WF_vars(WriteSuccess(r))
    /\ \A r \in Runs : WF_vars(WriteConflict(r))
    /\ \A r \in Runs : WF_vars(Rollback(r))
    /\ \A r \in Runs : WF_vars(Recompute(r))
    /\ \A r \in Runs : WF_vars(AckDelivered(r))
    /\ \A r \in Runs : WF_vars(AckLost(r))
    /\ \A r \in Runs : WF_vars(Reconcile(r))

Spec == Init /\ [][Next]_vars /\ Fair

Termination == <>AllDone

====
