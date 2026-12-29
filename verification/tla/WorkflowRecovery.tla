---- MODULE WorkflowRecovery ----
EXTENDS Naturals, Integers, Sequences, FiniteSets, TLC

Steps == {"step-1", "step-2"}
Generations == 1..2
Owners == {"owner-a", "owner-b"}
Statuses == {"pending", "completed"}
Results == {"none", "completed", "replayed", "stale-rejected"}

VARIABLES clock, leaseGeneration, leaseOwner, deadline, status, intentRecorded,
          intentGeneration, intentDeadline, actionPending, actionGeneration,
          effectApplied, completionEvents, replayObserved, staleRejected,
          crashed, cancelled, terminal, lastResult

vars == <<clock, leaseGeneration, leaseOwner, deadline, status, intentRecorded,
           intentGeneration, intentDeadline, actionPending, actionGeneration,
           effectApplied, completionEvents, replayObserved, staleRejected,
           crashed, cancelled, terminal, lastResult>>

PriorDone(s) == s = "step-1" \/ status["step-1"] = "completed"

Init ==
    /\ clock = 0
    /\ leaseGeneration = 1
    /\ leaseOwner = "owner-a"
    /\ deadline = [s \in Steps |-> IF s = "step-1" THEN 2 ELSE 3]
    /\ status = [s \in Steps |-> "pending"]
    /\ intentRecorded = [s \in Steps |-> FALSE]
    /\ intentGeneration = [s \in Steps |-> 1]
    /\ intentDeadline = [s \in Steps |-> IF s = "step-1" THEN 2 ELSE 3]
    /\ actionPending = [s \in Steps |-> FALSE]
    /\ actionGeneration = [s \in Steps |-> 1]
    /\ effectApplied = [s \in Steps |-> FALSE]
    /\ completionEvents = <<>>
    /\ replayObserved = [s \in Steps |-> FALSE]
    /\ staleRejected = [s \in Steps |-> FALSE]
    /\ crashed = FALSE
    /\ cancelled = FALSE
    /\ terminal = FALSE
    /\ lastResult = "none"

RecordIntent(s) ==
    /\ ~crashed /\ ~cancelled /\ ~terminal
    /\ s \in Steps /\ status[s] = "pending"
    /\ PriorDone(s) /\ (~intentRecorded[s] \/ staleRejected[s])
    /\ ~actionPending[s]
    /\ intentRecorded' = [intentRecorded EXCEPT ![s] = TRUE]
    /\ intentGeneration' = [intentGeneration EXCEPT ![s] = leaseGeneration]
    /\ intentDeadline' = [intentDeadline EXCEPT ![s] = deadline[s]]
    /\ staleRejected' = [staleRejected EXCEPT ![s] = FALSE]
    /\ lastResult' = "none"
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   actionPending, actionGeneration, effectApplied,
                   completionEvents, replayObserved, crashed,
                   cancelled, terminal>>

StartAction(s) ==
    /\ ~crashed /\ ~cancelled /\ ~terminal
    /\ s \in Steps /\ status[s] = "pending"
    /\ intentRecorded[s] /\ ~actionPending[s]
    /\ actionPending' = [actionPending EXCEPT ![s] = TRUE]
    /\ actionGeneration' = [actionGeneration EXCEPT ![s] = intentGeneration[s]]
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   effectApplied, completionEvents, replayObserved,
                   staleRejected, crashed, cancelled, terminal, lastResult>>

InvokeAction(s) ==
    /\ ~crashed /\ ~cancelled /\ ~terminal
    /\ s \in Steps /\ actionPending[s] /\ intentRecorded[s]
    /\ actionGeneration[s] = leaseGeneration
    /\ clock >= intentDeadline[s]
    /\ IF effectApplied[s]
          THEN /\ effectApplied' = effectApplied
               /\ replayObserved' = [replayObserved EXCEPT ![s] = TRUE]
               /\ lastResult' = "replayed"
          ELSE /\ effectApplied' = [effectApplied EXCEPT ![s] = TRUE]
               /\ replayObserved' = replayObserved
               /\ lastResult' = "none"
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionPending, actionGeneration, completionEvents,
                   staleRejected, crashed, cancelled, terminal>>

CommitCompletion(s) ==
    /\ ~crashed /\ ~cancelled /\ ~terminal
    /\ s \in Steps /\ actionPending[s] /\ intentRecorded[s]
    /\ actionGeneration[s] = leaseGeneration
    /\ effectApplied[s] /\ status[s] = "pending"
    /\ clock >= intentDeadline[s]
    /\ status' = [status EXCEPT ![s] = "completed"]
    /\ completionEvents' = Append(completionEvents, s)
    /\ actionPending' = [actionPending EXCEPT ![s] = FALSE]
    /\ terminal' = IF s = "step-2" THEN TRUE ELSE terminal
    /\ lastResult' = "completed"
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionGeneration, effectApplied, replayObserved,
                   staleRejected, crashed, cancelled>>

RejectStaleAction(s) ==
    /\ ~crashed /\ ~cancelled /\ ~terminal
    /\ s \in Steps /\ actionPending[s] /\ intentRecorded[s]
    /\ actionGeneration[s] # leaseGeneration
    /\ actionPending' = [actionPending EXCEPT ![s] = FALSE]
    /\ staleRejected' = [staleRejected EXCEPT ![s] = TRUE]
    /\ lastResult' = "stale-rejected"
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionGeneration, effectApplied, completionEvents,
                   replayObserved, crashed, cancelled, terminal>>

RenewLease ==
    /\ ~crashed /\ ~cancelled /\ ~terminal
    /\ leaseGeneration = 1
    /\ leaseGeneration' = 2
    /\ leaseOwner' = "owner-b"
    /\ UNCHANGED <<clock, deadline, status, intentRecorded, intentGeneration,
                   intentDeadline, actionPending, actionGeneration,
                   effectApplied, completionEvents, replayObserved,
                   staleRejected, crashed, cancelled, terminal, lastResult>>

Tick ==
    /\ ~crashed /\ ~terminal /\ clock < 3
    /\ clock' = clock + 1
    /\ UNCHANGED <<leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionPending, actionGeneration, effectApplied,
                   completionEvents, replayObserved, staleRejected, crashed,
                   cancelled, terminal, lastResult>>

Crash ==
    /\ ~crashed /\ ~terminal
    /\ crashed' = TRUE
    /\ actionPending' = [s \in Steps |-> FALSE]
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionGeneration, effectApplied, completionEvents,
                   replayObserved, staleRejected, cancelled, terminal, lastResult>>

Restart ==
    /\ crashed
    /\ crashed' = FALSE
    /\ actionPending' = [s \in Steps |-> FALSE]
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionGeneration, effectApplied, completionEvents,
                   replayObserved, staleRejected, cancelled, terminal, lastResult>>

CompleteTerminal ==
    /\ ~crashed /\ ~cancelled /\ ~terminal
    /\ \A s \in Steps : status[s] = "completed"
    /\ terminal' = TRUE
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionPending, actionGeneration, effectApplied,
                   completionEvents, replayObserved, staleRejected, crashed,
                   cancelled, lastResult>>

CancelTerminal ==
    /\ ~crashed /\ ~terminal
    /\ ~(status["step-1"] = "completed" /\ status["step-2"] = "completed")
    /\ cancelled' = TRUE
    /\ terminal' = TRUE
    /\ actionPending' = [s \in Steps |-> FALSE]
    /\ UNCHANGED <<clock, leaseGeneration, leaseOwner, deadline, status,
                   intentRecorded, intentGeneration, intentDeadline,
                   actionGeneration, effectApplied, completionEvents,
                   replayObserved, staleRejected, crashed, lastResult>>

TerminalStutter ==
    /\ terminal
    /\ UNCHANGED vars

Next ==
    \/ \E s \in Steps : RecordIntent(s)
    \/ \E s \in Steps : StartAction(s)
    \/ \E s \in Steps : InvokeAction(s)
    \/ \E s \in Steps : CommitCompletion(s)
    \/ \E s \in Steps : RejectStaleAction(s)
    \/ RenewLease \/ Tick \/ Crash \/ Restart
    \/ CancelTerminal \/ TerminalStutter

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ clock \in 0..3
    /\ leaseGeneration \in Generations
    /\ leaseOwner \in Owners
    /\ deadline \in [Steps -> 2..3]
    /\ status \in [Steps -> Statuses]
    /\ intentRecorded \in [Steps -> BOOLEAN]
    /\ intentGeneration \in [Steps -> Generations]
    /\ intentDeadline \in [Steps -> 2..3]
    /\ actionPending \in [Steps -> BOOLEAN]
    /\ actionGeneration \in [Steps -> Generations]
    /\ effectApplied \in [Steps -> BOOLEAN]
    /\ completionEvents \in Seq(Steps)
    /\ Len(completionEvents) <= 2
    /\ replayObserved \in [Steps -> BOOLEAN]
    /\ staleRejected \in [Steps -> BOOLEAN]
    /\ crashed \in BOOLEAN /\ cancelled \in BOOLEAN /\ terminal \in BOOLEAN
    /\ lastResult \in Results

DeadlineRecorded ==
    /\ deadline = [s \in Steps |-> IF s = "step-1" THEN 2 ELSE 3]
    /\ \A s \in Steps : intentRecorded[s] => intentDeadline[s] = deadline[s]

IntentBeforeAction ==
    \A s \in Steps : actionPending[s] =>
        intentRecorded[s] /\ actionGeneration[s] = intentGeneration[s]

OrderedSteps == status["step-2"] = "completed" => status["step-1"] = "completed"

NoDuplicateCompletion ==
    /\ \A s \in Steps : Cardinality({i \in 1..Len(completionEvents) : completionEvents[i] = s}) <= 1
    /\ \A s \in Steps : status[s] = "completed" =>
        s \in {completionEvents[i] : i \in 1..Len(completionEvents)}

CompletionMatchesStatus ==
    \A s \in Steps : (s \in {completionEvents[i] : i \in 1..Len(completionEvents)}) =
        (status[s] = "completed")

EffectHasIntent == \A s \in Steps : effectApplied[s] => intentRecorded[s]

NoEarlyEffects ==
    \A s \in Steps : effectApplied[s] => clock >= intentDeadline[s]

TerminalAtomicity ==
    /\ terminal = (cancelled \/ (status["step-1"] = "completed" /\ status["step-2"] = "completed"))
    /\ cancelled => terminal
    /\ terminal => ~actionPending["step-1"] /\ ~actionPending["step-2"]

StaleWriterRejected ==
    \A s \in Steps : staleRejected[s] =>
        intentGeneration[s] # leaseGeneration

THEOREM Spec => []TypeOK
THEOREM Spec => []DeadlineRecorded
THEOREM Spec => []IntentBeforeAction
THEOREM Spec => []OrderedSteps
THEOREM Spec => []NoDuplicateCompletion
THEOREM Spec => []CompletionMatchesStatus
THEOREM Spec => []EffectHasIntent
THEOREM Spec => []NoEarlyEffects
THEOREM Spec => []TerminalAtomicity
THEOREM Spec => []StaleWriterRejected
====
