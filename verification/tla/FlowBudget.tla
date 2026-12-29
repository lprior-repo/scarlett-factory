---- MODULE FlowBudget ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Runs, Budget, ExternalSpend, MaxPrice, MaxAttempts, MaxWrites, MaxConflicts
Phases == {"snapshot", "local", "write", "ack", "lost", "rollback", "recompute", "done"}

VARIABLES phase, snapRemaining, snapVersion, snapPrice, localRemaining, attempts,
          remaining, version, price, accepted, ackKnown, writes, conflicts,
          legacySpent, effects, conflictEvidence
vars == <<phase, snapRemaining, snapVersion, snapPrice, localRemaining, attempts,
           remaining, version, price, accepted, ackKnown, writes, conflicts,
           legacySpent, effects, conflictEvidence>>

Init ==
    /\ Runs # {} /\ Budget \in Nat /\ ExternalSpend \in Nat
    /\ MaxPrice \in Nat /\ MaxAttempts \in Nat /\ MaxWrites \in Nat
    /\ MaxConflicts \in Nat /\ Budget > 0 /\ ExternalSpend <= Budget
    /\ MaxPrice > 0 /\ MaxAttempts > 0 /\ MaxWrites >= Budget
    /\ MaxConflicts >= Cardinality(Runs)
    /\ phase = [r \in Runs |-> "snapshot"]
    /\ snapRemaining = [r \in Runs |-> Budget]
    /\ snapVersion = [r \in Runs |-> 0]
    /\ snapPrice = [r \in Runs |-> 1]
    /\ localRemaining = [r \in Runs |-> Budget]
    /\ attempts = [r \in Runs |-> 0]
    /\ remaining = Budget /\ version = 0 /\ price = 1
    /\ accepted = [r \in Runs |-> FALSE]
    /\ ackKnown = [r \in Runs |-> FALSE]
    /\ writes = 0 /\ conflicts = 0 /\ legacySpent = 0
    /\ effects = {} /\ conflictEvidence = [r \in Runs |-> FALSE]

Snapshot(r) ==
    /\ phase[r] = "snapshot"
    /\ snapRemaining' = [snapRemaining EXCEPT ![r] = remaining]
    /\ snapVersion' = [snapVersion EXCEPT ![r] = version]
    /\ snapPrice' = [snapPrice EXCEPT ![r] = price]
    /\ localRemaining' = [localRemaining EXCEPT ![r] = remaining]
    /\ phase' = [phase EXCEPT ![r] = "local"]
    /\ UNCHANGED <<attempts, remaining, version, price, accepted, ackKnown,
                   writes, conflicts, legacySpent, effects, conflictEvidence>>

LegacySpend ==
    /\ legacySpent < ExternalSpend /\ remaining > 0 /\ price < MaxPrice
    /\ remaining' = remaining - 1 /\ legacySpent' = legacySpent + 1
    /\ price' = price + 1
    /\ UNCHANGED <<phase, snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, version, accepted, ackKnown, writes, conflicts,
                   effects, conflictEvidence>>

LocalAdmit(r) ==
    /\ phase[r] = "local" /\ localRemaining[r] > 0
    /\ attempts[r] < MaxAttempts
    /\ localRemaining' = [localRemaining EXCEPT ![r] = @ - 1]
    /\ attempts' = [attempts EXCEPT ![r] = @ + 1]
    /\ phase' = [phase EXCEPT ![r] = "write"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, remaining, version,
                   price, accepted, ackKnown, writes, conflicts, legacySpent,
                   effects, conflictEvidence>>

NoLocalBudget(r) ==
    /\ phase[r] = "local" /\ localRemaining[r] = 0
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, remaining, version, price, accepted, ackKnown,
                   writes, conflicts, legacySpent, effects, conflictEvidence>>

Exhausted(r) ==
    /\ phase[r] = "local" /\ attempts[r] = MaxAttempts
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, remaining, version, price, accepted, ackKnown,
                   writes, conflicts, legacySpent, effects, conflictEvidence>>

WriteSuccess(r) ==
    /\ phase[r] = "write" /\ snapVersion[r] = version /\ snapPrice[r] = price
    /\ remaining > 0 /\ ~accepted[r]
    /\ remaining' = remaining - 1 /\ version' = version + 1
    /\ accepted' = [accepted EXCEPT ![r] = TRUE]
    /\ writes' = writes + 1 /\ effects' = effects \cup {r}
    /\ phase' = [phase EXCEPT ![r] = "ack"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, price, ackKnown, conflicts, legacySpent,
                   conflictEvidence>>

WriteConflict(r) ==
    /\ phase[r] = "write"
    /\ (snapVersion[r] # version \/ snapPrice[r] # price)
    /\ conflicts < MaxConflicts
    /\ conflictEvidence' = [conflictEvidence EXCEPT ![r] = TRUE]
    /\ phase' = [phase EXCEPT ![r] = "rollback"] /\ conflicts' = conflicts + 1
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, remaining, version, price, accepted, ackKnown,
                   writes, legacySpent, effects>>

WriteAbandon(r) ==
    /\ phase[r] = "write"
    /\ attempts[r] = MaxAttempts
    /\ (snapVersion[r] # version \/ snapPrice[r] # price)
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, remaining, version, price, accepted, ackKnown,
                   writes, conflicts, legacySpent, effects, conflictEvidence>>

Rollback(r) ==
    /\ phase[r] = "rollback"
    /\ localRemaining' = [localRemaining EXCEPT ![r] = snapRemaining[r]]
    /\ phase' = [phase EXCEPT ![r] = "recompute"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, attempts, remaining,
                   version, price, accepted, ackKnown, writes, conflicts,
                   legacySpent, effects, conflictEvidence>>

Recompute(r) ==
    /\ phase[r] = "recompute"
    /\ snapRemaining' = [snapRemaining EXCEPT ![r] = remaining]
    /\ snapVersion' = [snapVersion EXCEPT ![r] = version]
    /\ snapPrice' = [snapPrice EXCEPT ![r] = price]
    /\ localRemaining' = [localRemaining EXCEPT ![r] = remaining]
    /\ phase' = [phase EXCEPT ![r] = "local"]
    /\ UNCHANGED <<attempts, remaining, version, price, accepted, ackKnown,
                   writes, conflicts, legacySpent, effects, conflictEvidence>>

AckDelivered(r) ==
    /\ phase[r] = "ack" /\ ackKnown' = [ackKnown EXCEPT ![r] = TRUE]
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, remaining, version, price, accepted, writes,
                   conflicts, legacySpent, effects, conflictEvidence>>

AckLost(r) ==
    /\ phase[r] = "ack" /\ phase' = [phase EXCEPT ![r] = "lost"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, remaining, version, price, accepted, ackKnown,
                   writes, conflicts, legacySpent, effects, conflictEvidence>>

Reconcile(r) ==
    /\ phase[r] = "lost" /\ accepted[r]
    /\ ackKnown' = [ackKnown EXCEPT ![r] = TRUE]
    /\ phase' = [phase EXCEPT ![r] = "done"]
    /\ UNCHANGED <<snapRemaining, snapVersion, snapPrice, localRemaining,
                   attempts, remaining, version, price, accepted, writes,
                   conflicts, legacySpent, effects, conflictEvidence>>

Terminal == /\ \A r \in Runs : phase[r] = "done" /\ UNCHANGED vars

Next ==
    \/ LegacySpend
    \/ \E r \in Runs : Snapshot(r)
    \/ \E r \in Runs : LocalAdmit(r)
    \/ \E r \in Runs : NoLocalBudget(r)
    \/ \E r \in Runs : Exhausted(r)
    \/ \E r \in Runs : WriteSuccess(r)
    \/ \E r \in Runs : WriteConflict(r)
    \/ \E r \in Runs : WriteAbandon(r)
    \/ \E r \in Runs : Rollback(r)
    \/ \E r \in Runs : Recompute(r)
    \/ \E r \in Runs : AckDelivered(r)
    \/ \E r \in Runs : AckLost(r)
    \/ \E r \in Runs : Reconcile(r)
    \/ Terminal

TypeOK ==
    /\ phase \in [Runs -> Phases] /\ snapRemaining \in [Runs -> 0..Budget]
    /\ snapVersion \in [Runs -> 0..MaxWrites]
    /\ snapPrice \in [Runs -> 1..MaxPrice]
    /\ localRemaining \in [Runs -> 0..Budget]
    /\ attempts \in [Runs -> 0..MaxAttempts]
    /\ remaining \in 0..Budget /\ version \in 0..MaxWrites
    /\ price \in 1..MaxPrice /\ accepted \in [Runs -> BOOLEAN]
    /\ ackKnown \in [Runs -> BOOLEAN] /\ writes \in 0..MaxWrites
    /\ conflicts \in 0..MaxConflicts /\ legacySpent \in 0..ExternalSpend
    /\ effects \subseteq Runs /\ conflictEvidence \in [Runs -> BOOLEAN]

MoneyConservation ==
    remaining + legacySpent + Cardinality({r \in Runs : accepted[r]}) = Budget
NoDuplicateAcceptance == writes = Cardinality({r \in Runs : accepted[r]})
NoEffectRelease == effects = {r \in Runs : accepted[r]}
ConflictEvidence == \A r \in Runs : conflictEvidence[r] => conflicts > 0
NoStaleWrite == \A r \in Runs : phase[r] = "write" => ~accepted[r]
LocalBounds == \A r \in Runs : localRemaining[r] <= snapRemaining[r]
AckConsistency == \A r \in Runs : ackKnown[r] => accepted[r]
ExactLimits == /\ writes <= MaxWrites /\ conflicts <= MaxConflicts
                 /\ \A r \in Runs : attempts[r] <= MaxAttempts
Safety == /\ TypeOK /\ MoneyConservation /\ NoDuplicateAcceptance
         /\ NoEffectRelease /\ ConflictEvidence /\ NoStaleWrite
         /\ LocalBounds /\ AckConsistency /\ ExactLimits
AllDone == \A r \in Runs : phase[r] = "done"
Fair == /\ \A r \in Runs : WF_vars(Snapshot(r))
        /\ \A r \in Runs : WF_vars(LocalAdmit(r))
        /\ \A r \in Runs : WF_vars(NoLocalBudget(r))
        /\ \A r \in Runs : WF_vars(Exhausted(r))
        /\ \A r \in Runs : WF_vars(WriteSuccess(r))
        /\ \A r \in Runs : WF_vars(WriteConflict(r))
        /\ \A r \in Runs : WF_vars(WriteAbandon(r))
        /\ \A r \in Runs : WF_vars(Rollback(r))
        /\ \A r \in Runs : WF_vars(Recompute(r))
        /\ \A r \in Runs : WF_vars(AckDelivered(r))
        /\ \A r \in Runs : WF_vars(AckLost(r))
        /\ \A r \in Runs : WF_vars(Reconcile(r))
Spec == Init /\ [][Next]_vars /\ Fair
Termination == <>AllDone
====
