---- MODULE TurnRetryTombstone ----
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS MaxClock, MaxEvents
Attempts == {1, 2}
ElapsedKinds == {"retry", "wrong", "duplicate"}
StopKinds == {"none", "polite", "group_kill", "root_kill"}
ErrorKinds == {"wrong_attempt", "unexpected_retry", "unknown_firing", "after_finish"}
Phases == {"idle", "running", "blocked", "terminal"}
Outcomes == {"none", "cancelled", "success"}

VARIABLES clock, phase, attempt, retryDue, retryPending, tombstone,
          stopKind, siblingRunning, elapsedAttempt, elapsedPending, elapsedConsumed,
          admissionAttempts, retryCount, errorKinds, errorCount,
          history, started, retryScheduled, cancelObserved, cancelCount,
          lateElapsedCount, retryAdmissionCount, outcome
vars == <<clock, phase, attempt, retryDue, retryPending, tombstone,
           stopKind, siblingRunning, elapsedAttempt, elapsedPending, elapsedConsumed,
           admissionAttempts, retryCount, errorKinds, errorCount,
           history, started, retryScheduled, cancelObserved, cancelCount,
           lateElapsedCount, retryAdmissionCount, outcome>>

Init ==
    /\ clock = 0
    /\ phase = "idle"
    /\ attempt = 0
    /\ retryDue = 0
    /\ retryPending = FALSE
    /\ tombstone = FALSE
    /\ stopKind = "none"
    /\ siblingRunning = FALSE
    /\ elapsedAttempt = 0
    /\ elapsedPending = FALSE
    /\ elapsedConsumed = FALSE
    /\ admissionAttempts = {}
    /\ retryCount = 0
    /\ errorKinds = {}
    /\ errorCount = 0
    /\ history = <<>>
    /\ started = FALSE
    /\ retryScheduled = FALSE
    /\ cancelObserved = FALSE
    /\ cancelCount = 0
    /\ lateElapsedCount = 0
    /\ retryAdmissionCount = 0
    /\ outcome = "none"

Tick ==
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<phase, attempt, retryDue, retryPending, tombstone,
        elapsedAttempt, elapsedPending, elapsedConsumed, admissionAttempts,
        retryCount, errorKinds, errorCount, history, started, retryScheduled,
        stopKind, siblingRunning,
        cancelObserved, cancelCount, lateElapsedCount, retryAdmissionCount,
        outcome>>

Start ==
    /\ phase = "idle"
    /\ Len(history) < MaxEvents
    /\ phase' = "running"
    /\ attempt' = 1
    /\ admissionAttempts' = admissionAttempts \cup {1}
    /\ started' = TRUE
    /\ history' = Append(history, "admit-1")
    /\ stopKind' = stopKind
    /\ siblingRunning' = siblingRunning
    /\ UNCHANGED <<clock, retryDue, retryPending, tombstone, elapsedAttempt,
        elapsedPending, elapsedConsumed, retryCount, errorKinds, errorCount,
        retryScheduled, cancelObserved, cancelCount, lateElapsedCount,
        retryAdmissionCount, outcome>>

FailAndScheduleRetry ==
    /\ phase = "running"
    /\ attempt = 1
    /\ ~retryScheduled
    /\ Len(history) < MaxEvents
    /\ phase' = "blocked"
    /\ retryDue' = clock + 1
    /\ retryPending' = TRUE
    /\ retryScheduled' = TRUE
    /\ retryCount' = retryCount + 1
    /\ history' = Append(history, "retry-scheduled")
    /\ UNCHANGED <<clock, attempt, tombstone, stopKind, siblingRunning,
        elapsedAttempt, elapsedPending, elapsedConsumed, admissionAttempts,
        errorKinds, errorCount, started, cancelObserved, cancelCount,
        lateElapsedCount, retryAdmissionCount, outcome>>

CancelBlockedRetry ==
    /\ phase = "blocked"
    /\ retryPending
    /\ ~siblingRunning
    /\ Len(history) < MaxEvents
    /\ phase' = "terminal"
    /\ retryPending' = FALSE
    /\ tombstone' = TRUE
    /\ stopKind' = "polite"
    /\ siblingRunning' = siblingRunning
    /\ cancelObserved' = TRUE
    /\ cancelCount' = cancelCount + 1
    /\ outcome' = "cancelled"
    /\ history' = Append(history, "cancel")
    /\ UNCHANGED <<clock, attempt, retryDue, elapsedAttempt, elapsedPending,
        elapsedConsumed, admissionAttempts, retryCount, errorKinds, errorCount,
        started, retryScheduled, lateElapsedCount, retryAdmissionCount>>

SiblingStartsWhileRetryBlocked ==
    /\ phase = "blocked"
    /\ retryPending
    /\ ~siblingRunning
    /\ Len(history) < MaxEvents
    /\ siblingRunning' = TRUE
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        stopKind, elapsedAttempt, elapsedPending, elapsedConsumed,
        admissionAttempts, retryCount, errorKinds, errorCount, history,
        started, retryScheduled, cancelObserved, cancelCount, lateElapsedCount,
        retryAdmissionCount, outcome>>

GroupKillBlockedRetry ==
    /\ phase = "blocked"
    /\ retryPending
    /\ siblingRunning = TRUE
    /\ Len(history) < MaxEvents
    /\ phase' = "terminal"
    /\ retryPending' = FALSE
    /\ tombstone' = TRUE
    /\ stopKind' = "group_kill"
    /\ siblingRunning' = siblingRunning
    /\ cancelObserved' = TRUE
    /\ cancelCount' = cancelCount + 1
    /\ outcome' = "cancelled"
    /\ history' = Append(history, "cancel")
    /\ UNCHANGED <<clock, attempt, retryDue, elapsedAttempt,
        elapsedPending, elapsedConsumed, admissionAttempts, retryCount,
        errorKinds, errorCount, started, retryScheduled, lateElapsedCount,
        retryAdmissionCount>>

RootKillWithSiblingRunning ==
    /\ phase = "blocked"
    /\ retryPending
    /\ Len(history) < MaxEvents
    /\ phase' = "terminal"
    /\ retryPending' = FALSE
    /\ tombstone' = FALSE
    /\ stopKind' = "root_kill"
    /\ siblingRunning' = TRUE
    /\ cancelObserved' = TRUE
    /\ cancelCount' = cancelCount + 1
    /\ outcome' = "cancelled"
    /\ history' = Append(history, "cancel")
    /\ UNCHANGED <<clock, attempt, retryDue, elapsedAttempt, elapsedPending,
        elapsedConsumed, admissionAttempts, retryCount, errorKinds, errorCount,
        started, retryScheduled, lateElapsedCount, retryAdmissionCount>>

QueueElapsed ==
    /\ (phase \in {"blocked", "terminal"}
        \/ (phase = "running" /\ attempt = 2
            /\ Len(history) + 3 <= MaxEvents))
    /\ elapsedPending = FALSE
    /\ elapsedAttempt' \in {1, 2, 3}
    /\ Len(history) < MaxEvents
    /\ elapsedPending' = TRUE
    /\ history' = Append(history, "elapsed-delivered")
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        stopKind, siblingRunning, elapsedConsumed, admissionAttempts, retryCount,
        errorKinds, errorCount, started, retryScheduled, cancelObserved,
        cancelCount, lateElapsedCount, retryAdmissionCount, outcome>>

ConsumeRetryElapsed ==
    /\ phase = "blocked"
    /\ retryPending
    /\ elapsedPending
    /\ elapsedAttempt = 2
    /\ clock >= retryDue
    /\ Len(history) < MaxEvents
    /\ phase' = "running"
    /\ attempt' = 2
    /\ retryPending' = FALSE
    /\ elapsedPending' = FALSE
    /\ elapsedConsumed' = TRUE
    /\ history' = Append(history, "retry-elapsed")
    /\ stopKind' = stopKind
    /\ siblingRunning' = siblingRunning
    /\ UNCHANGED <<clock, retryDue, tombstone, elapsedAttempt, admissionAttempts,
        retryCount, errorKinds, errorCount, started, retryScheduled,
        cancelObserved, cancelCount, lateElapsedCount, retryAdmissionCount,
        outcome>>

AdmitRetry ==
    /\ phase = "running"
    /\ attempt = 2
    /\ 2 \notin admissionAttempts
    /\ Len(history) < MaxEvents
    /\ admissionAttempts' = admissionAttempts \cup {2}
    /\ retryAdmissionCount' = retryAdmissionCount + 1
    /\ history' = Append(history, "admit-2")
    /\ stopKind' = stopKind
    /\ siblingRunning' = siblingRunning
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        elapsedAttempt, elapsedPending, elapsedConsumed, retryCount, errorKinds,
        errorCount, started, retryScheduled, cancelObserved, cancelCount,
        lateElapsedCount, outcome>>

FinishRetry ==
    /\ phase = "running"
    /\ attempt = 2
    /\ 2 \in admissionAttempts
    /\ Len(history) < MaxEvents
    /\ phase' = "terminal"
    /\ outcome' = "success"
    /\ history' = Append(history, "retry-finished")
    /\ stopKind' = stopKind
    /\ siblingRunning' = siblingRunning
    /\ UNCHANGED <<clock, attempt, retryDue, retryPending, tombstone,
        elapsedAttempt, elapsedPending, elapsedConsumed, admissionAttempts,
        retryCount, errorKinds, errorCount, started, retryScheduled,
        cancelObserved, cancelCount, lateElapsedCount, retryAdmissionCount>>

ConsumeTombstoneElapsed ==
    /\ phase = "terminal"
    /\ outcome = "cancelled"
    /\ tombstone
    /\ elapsedPending
    /\ elapsedAttempt = 2
    /\ Len(history) < MaxEvents
    /\ tombstone' = FALSE
    /\ elapsedPending' = FALSE
    /\ elapsedConsumed' = TRUE
    /\ lateElapsedCount' = lateElapsedCount + 1
    /\ history' = Append(history, "late-elapsed-consumed")
    /\ stopKind' = stopKind
    /\ siblingRunning' = siblingRunning
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, elapsedAttempt,
        admissionAttempts, retryCount, errorKinds, errorCount, started,
        retryScheduled, cancelObserved, cancelCount, retryAdmissionCount,
        outcome>>

RejectLateElapsed ==
    /\ phase = "terminal"
    /\ outcome = "cancelled"
    /\ elapsedPending
    /\ elapsedAttempt \in {1, 3}
    /\ Len(history) < MaxEvents
    /\ elapsedPending' = FALSE
    /\ errorKinds' = errorKinds \cup {"wrong_attempt"}
    /\ errorCount' = errorCount + 1
    /\ history' = Append(history, "error-wrong-attempt")
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        stopKind, siblingRunning, elapsedAttempt, elapsedConsumed, admissionAttempts,
        retryCount, started,
        retryScheduled, cancelObserved, cancelCount, lateElapsedCount,
        retryAdmissionCount, outcome>>

RejectUnexpectedRetry ==
    /\ phase = "running"
    /\ attempt = 2
    /\ elapsedPending
    /\ elapsedAttempt = 1
    /\ Len(history) < MaxEvents
    /\ elapsedPending' = FALSE
    /\ errorKinds' = errorKinds \cup {"unexpected_retry"}
    /\ errorCount' = errorCount + 1
    /\ history' = Append(history, "error-unexpected-retry")
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        stopKind, siblingRunning, elapsedAttempt, elapsedConsumed, admissionAttempts,
        retryCount, started, retryScheduled, cancelObserved, cancelCount,
        lateElapsedCount, retryAdmissionCount, outcome>>

RejectElapsedAfterRetry ==
    /\ phase = "running"
    /\ attempt = 2
    /\ elapsedPending
    /\ elapsedAttempt = 3
    /\ Len(history) < MaxEvents
    /\ elapsedPending' = FALSE
    /\ errorKinds' = errorKinds \cup {"wrong_attempt"}
    /\ errorCount' = errorCount + 1
    /\ history' = Append(history, "error-wrong-attempt")
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        stopKind, siblingRunning, elapsedAttempt, elapsedConsumed, admissionAttempts,
        retryCount, started,
        retryScheduled, cancelObserved, cancelCount, lateElapsedCount,
        retryAdmissionCount, outcome>>

RejectRootLateElapsed ==
    /\ phase = "terminal"
    /\ outcome = "cancelled"
    /\ siblingRunning
    /\ ~elapsedConsumed
    /\ elapsedPending
    /\ elapsedAttempt = 2
    /\ Len(history) < MaxEvents
    /\ elapsedPending' = FALSE
    /\ elapsedConsumed' = TRUE
    /\ errorKinds' = errorKinds \cup {"unknown_firing"}
    /\ errorCount' = errorCount + 1
    /\ history' = Append(history, "error-unknown-firing")
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        stopKind, siblingRunning, elapsedAttempt,
        admissionAttempts, retryCount, started, retryScheduled,
        cancelObserved, cancelCount, lateElapsedCount, retryAdmissionCount,
        outcome>>

RejectSecondLateElapsed ==
    /\ phase = "terminal"
    /\ outcome = "cancelled"
    /\ ~tombstone
    /\ elapsedConsumed
    /\ elapsedPending
    /\ elapsedAttempt = 2
    /\ Len(history) < MaxEvents
    /\ elapsedPending' = FALSE
    /\ errorKinds' = errorKinds \cup {IF siblingRunning THEN "unknown_firing" ELSE "after_finish"}
    /\ errorCount' = errorCount + 1
    /\ history' = Append(history, "error-second-late")
    /\ stopKind' = stopKind
    /\ siblingRunning' = siblingRunning
    /\ UNCHANGED <<clock, phase, attempt, retryDue, retryPending, tombstone,
        elapsedAttempt, elapsedConsumed, admissionAttempts, retryCount, started,
        retryScheduled, cancelObserved, cancelCount, lateElapsedCount,
        retryAdmissionCount, outcome>>

TerminalStutter ==
    /\ phase = "terminal"
    /\ UNCHANGED vars

Next == Tick \/ Start \/ FailAndScheduleRetry \/ CancelBlockedRetry
        \/ SiblingStartsWhileRetryBlocked \/ GroupKillBlockedRetry \/ RootKillWithSiblingRunning
        \/ QueueElapsed \/ ConsumeRetryElapsed \/ AdmitRetry \/ FinishRetry
        \/ ConsumeTombstoneElapsed \/ RejectLateElapsed \/ RejectRootLateElapsed
        \/ RejectSecondLateElapsed \/ RejectElapsedAfterRetry \/ RejectUnexpectedRetry \/ TerminalStutter

TypeOK ==
    /\ clock \in 0..MaxClock
    /\ phase \in Phases
    /\ attempt \in 0..2
    /\ retryDue \in Nat
    /\ retryPending \in BOOLEAN
    /\ tombstone \in BOOLEAN
    /\ stopKind \in StopKinds
    /\ siblingRunning \in BOOLEAN
    /\ elapsedAttempt \in 0..3
    /\ elapsedPending \in BOOLEAN
    /\ elapsedConsumed \in BOOLEAN
    /\ admissionAttempts \subseteq Attempts
    /\ retryCount \in 0..1
    /\ errorKinds \subseteq ErrorKinds
    /\ errorCount \in 0..MaxEvents
    /\ history \in Seq({"admit-1", "retry-scheduled", "cancel", "elapsed-delivered",
        "retry-elapsed",         "admit-2", "late-elapsed-consumed", "error-wrong-attempt",
        "error-unexpected-retry",
        "error-second-late", "error-unknown-firing", "retry-finished",
        "group-kill", "root-kill-sibling-running"})
    /\ Len(history) <= MaxEvents
    /\ started \in BOOLEAN
    /\ retryScheduled \in BOOLEAN
    /\ cancelObserved \in BOOLEAN
    /\ cancelCount \in 0..1
    /\ lateElapsedCount \in 0..1
    /\ retryAdmissionCount \in 0..1
    /\ outcome \in Outcomes

NoDuplicateAdmission ==
    /\ Cardinality(admissionAttempts) = IF started THEN retryAdmissionCount + 1 ELSE 0
    /\ retryAdmissionCount <= 1

NoDuplicateRetry == retryCount <= 1

CancelledRetryHasTombstone ==
    ((cancelObserved /\ stopKind \in {"polite", "group_kill"}) =>
                      /\ outcome = "cancelled"
                      /\ retryPending = FALSE
                      /\ retryAdmissionCount = 0)
    /\ ((cancelObserved /\ stopKind = "root_kill") =>
                      /\ outcome = "cancelled"
                      /\ retryPending = FALSE
                      /\ retryAdmissionCount = 0)

TombstoneConsumesAtMostOne ==
    /\ lateElapsedCount <= 1
    /\ lateElapsedCount = 1 => retryAdmissionCount = 0

TypedLateErrors ==
    /\ (\E i \in 1..Len(history) : history[i] = "error-unknown-firing") => "unknown_firing" \in errorKinds
    /\ (\E i \in 1..Len(history) : history[i] = "error-unexpected-retry") => "unexpected_retry" \in errorKinds
    /\ errorKinds \subseteq ErrorKinds
    /\ errorCount >= Cardinality(errorKinds)
    /\ (\E i \in 1..Len(history) : history[i] = "error-wrong-attempt") => "wrong_attempt" \in errorKinds
    /\ (\E i \in 1..Len(history) : history[i] = "error-second-late") =>
          ("unknown_firing" \in errorKinds \/ "after_finish" \in errorKinds)

HistoricalFacts ==
    /\ started => (\E i \in 1..Len(history) : history[i] = "admit-1")
    /\ retryScheduled => (\E i \in 1..Len(history) : history[i] = "retry-scheduled")
    /\ cancelObserved => (\E i \in 1..Len(history) : history[i] = "cancel")
    /\ cancelCount = Cardinality({i \in 1..Len(history) : history[i] = "cancel"})
    /\ lateElapsedCount = Cardinality({i \in 1..Len(history) : history[i] = "late-elapsed-consumed"})

RetryCancellationWitness ==
    retryScheduled /\ cancelObserved

WrongAttemptWitness ==
    "wrong_attempt" \in errorKinds

ReachabilityWitnesses ==
    /\ retryScheduled => started
    /\ cancelObserved => retryScheduled
    /\ ("wrong_attempt" \in errorKinds) => cancelObserved

NoLateConsumption ==
    stopKind = "root_kill" => lateElapsedCount = 0

NoRetryAdmission ==
    retryAdmissionCount <= 1

PreciseLateClassification ==
    ((\E i \in 1..Len(history) : history[i] = "error-second-late")) =>
        ((siblingRunning => "unknown_firing" \in errorKinds)
         /\ (~siblingRunning => "after_finish" \in errorKinds))

UnexpectedRetryWitness ==
    "unexpected_retry" \in errorKinds

RepeatedDuplicateWitness ==
    Cardinality({i \in 1..Len(history) : history[i] = "error-second-late"}) >= 2

UnexpectedRetryWitnessAbsent ==
    ~UnexpectedRetryWitness

RepeatedDuplicateWitnessAbsent ==
    ~RepeatedDuplicateWitness

NoDoubleLateError ==
    Cardinality(errorKinds) <= 3

PoliteWitness ==
    stopKind = "polite" /\ lateElapsedCount = 1 /\ "after_finish" \in errorKinds

KillWitness ==
    stopKind = "group_kill" /\ lateElapsedCount = 1 /\ "unknown_firing" \in errorKinds

WitnessAbsent ==
    ~(lateElapsedCount = 1 /\ "unknown_firing" \in errorKinds)
WitnessPresent ==
    lateElapsedCount = 1 /\ "unknown_firing" \in errorKinds

RetryCancellationReachable ==
    <> (retryScheduled /\ cancelObserved)

WrongAttemptReachable ==
    <> ("wrong_attempt" \in errorKinds)

Spec == Init /\ [][Next]_vars
====
