---- MODULE FlowExpiry ----
EXTENDS Naturals, TLC

Modes == {"safe", "check_first", "never"}
Phases == {"queued", "running", "checking", "done", "halted", "cancelled"}
Winners == {"none", "claim", "attempt", "cap", "cancel"}
Outcomes == {"none", "safe_reclaim", "worker_lost", "timeout_recheck", "cancel_grace"}
MaxClock == 12
LossCap == 5

VARIABLES mode, clock, phase, claimNo, oldClaimNo, attempt,
          claimDue, attemptDue, timeoutHandled, inboxCount,
          resultCount, resultClaimNo, staleRejected, losses, uncertain,
          lastReclaimAt, lastReclaimDue, timerWinner,
          expirySelected, cancelRequested, cancelGraceDue,
          reclaimOutcome, timeoutRecheckWitness, safeReclaimWitness
vars == <<mode, clock, phase, claimNo, oldClaimNo, attempt,
           claimDue, attemptDue, timeoutHandled, inboxCount,
           resultCount, resultClaimNo, staleRejected, losses, uncertain,
           lastReclaimAt, lastReclaimDue, timerWinner, expirySelected,
           cancelRequested, cancelGraceDue, reclaimOutcome,
           timeoutRecheckWitness, safeReclaimWitness>>

Init ==
    /\ mode \in Modes
    /\ clock = 0
    /\ phase = "queued"
    /\ claimNo = 0
    /\ oldClaimNo = 0
    /\ attempt = 0
    /\ claimDue = 2
    /\ attemptDue = 11
    /\ timeoutHandled = FALSE
    /\ inboxCount = 0
    /\ resultCount = 0
    /\ resultClaimNo = 0
    /\ staleRejected = FALSE
    /\ losses = 0
    /\ uncertain = FALSE
    /\ lastReclaimAt = 0
    /\ lastReclaimDue = 0
    /\ timerWinner = "none"
    /\ expirySelected = FALSE
    /\ cancelRequested = FALSE
    /\ cancelGraceDue = 12
    /\ reclaimOutcome = "none"
    /\ timeoutRecheckWitness = FALSE
    /\ safeReclaimWitness = FALSE

Tick ==
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<mode, phase, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, timeoutHandled, inboxCount, resultCount,
                    resultClaimNo, staleRejected, losses, uncertain,
                    lastReclaimAt, lastReclaimDue, timerWinner,
                    expirySelected, cancelRequested, cancelGraceDue,
                    reclaimOutcome, timeoutRecheckWitness,
                    safeReclaimWitness>>

Claim ==
    /\ phase = "queued"
    /\ phase' = "running"
    /\ claimNo' = 1
    /\ attempt' = 1
    /\ claimDue' = clock + 2
    /\ attemptDue' = clock + 11
    /\ UNCHANGED <<mode, clock, oldClaimNo, timeoutHandled, inboxCount,
                    resultCount, resultClaimNo, staleRejected, losses,
                    uncertain, lastReclaimAt, lastReclaimDue, timerWinner,
                    expirySelected, cancelRequested, cancelGraceDue,
                    reclaimOutcome, timeoutRecheckWitness,
                    safeReclaimWitness>>

SelectExpiry ==
    /\ phase = "running"
    /\ clock >= claimDue
    /\ ~expirySelected
    /\ expirySelected' = TRUE
    /\ UNCHANGED <<mode, clock, phase, claimNo, oldClaimNo, attempt,
                    claimDue, attemptDue, timeoutHandled, inboxCount,
                    resultCount, resultClaimNo, staleRejected, losses,
                    uncertain, lastReclaimAt, lastReclaimDue, timerWinner,
                    cancelRequested, cancelGraceDue, reclaimOutcome,
                    timeoutRecheckWitness, safeReclaimWitness>>

ReclaimTimeout ==
    /\ phase = "running"
    /\ expirySelected
    /\ clock >= attemptDue
    /\ clock < cancelGraceDue
    /\ timeoutHandled' = TRUE
    /\ phase' = "halted"
    /\ uncertain' = TRUE
    /\ timerWinner' = "attempt"
    /\ reclaimOutcome' = "timeout_recheck"
    /\ timeoutRecheckWitness' = TRUE
    /\ safeReclaimWitness' = FALSE
    /\ expirySelected' = FALSE
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, inboxCount, resultCount, resultClaimNo,
                    staleRejected, losses, lastReclaimAt, lastReclaimDue,
                    cancelRequested, cancelGraceDue>>

ReclaimCancelGrace ==
    /\ phase = "running"
    /\ expirySelected
    /\ clock >= cancelGraceDue
    /\ phase' = "cancelled"
    /\ timerWinner' = "cancel"
    /\ reclaimOutcome' = "cancel_grace"
    /\ safeReclaimWitness' = FALSE
    /\ expirySelected' = FALSE
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, timeoutHandled, inboxCount, resultCount,
                    resultClaimNo, staleRejected, losses, uncertain,
                    lastReclaimAt, lastReclaimDue, cancelRequested,
                    cancelGraceDue, timeoutRecheckWitness>>

ReclaimWorkerLost ==
    /\ phase = "running"
    /\ expirySelected
    /\ clock < attemptDue
    /\ clock < cancelGraceDue
    /\ losses = LossCap - 1
    /\ claimNo' = claimNo + 1
    /\ oldClaimNo' = claimNo
    /\ losses' = LossCap
    /\ lastReclaimAt' = clock
    /\ lastReclaimDue' = attemptDue
    /\ claimDue' = clock + 2
    /\ timerWinner' = "claim"
    /\ reclaimOutcome' = "worker_lost"
    /\ safeReclaimWitness' = FALSE
    /\ expirySelected' = FALSE
    /\ phase' = "halted"
    /\ UNCHANGED <<mode, clock, attempt, attemptDue, timeoutHandled,
                    inboxCount, resultCount, resultClaimNo, staleRejected,
                    uncertain, cancelRequested, cancelGraceDue,
                    timeoutRecheckWitness>>

ReclaimSafe ==
    /\ phase = "running"
    /\ expirySelected
    /\ clock < attemptDue
    /\ clock < cancelGraceDue
    /\ losses < LossCap - 1
    /\ claimNo' = claimNo + 1
    /\ oldClaimNo' = claimNo
    /\ losses' = losses + 1
    /\ lastReclaimAt' = clock
    /\ lastReclaimDue' = attemptDue
    /\ claimDue' = clock + 2
    /\ timerWinner' = "claim"
    /\ reclaimOutcome' = "safe_reclaim"
    /\ safeReclaimWitness' = TRUE
    /\ expirySelected' = FALSE
    /\ phase' = IF mode = "never" THEN "halted"
                 ELSE IF losses + 1 = LossCap THEN "halted"
                 ELSE IF mode = "safe" THEN "running"
                 ELSE "checking"
    /\ uncertain' = IF mode = "never" THEN TRUE ELSE uncertain
    /\ UNCHANGED <<mode, clock, attempt, attemptDue, timeoutHandled,
                    inboxCount, resultCount, resultClaimNo, staleRejected,
                    cancelRequested, cancelGraceDue, timeoutRecheckWitness>>

CheckedRetry ==
    /\ mode = "check_first"
    /\ phase = "checking"
    /\ clock < attemptDue
    /\ phase' = "running"
    /\ claimDue' = clock + 2
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, attemptDue,
                    timeoutHandled, inboxCount, resultCount, staleRejected,
                    resultClaimNo, losses, uncertain, lastReclaimAt,
                    lastReclaimDue, timerWinner, expirySelected,
                    cancelRequested, cancelGraceDue, reclaimOutcome,
                    timeoutRecheckWitness, safeReclaimWitness>>

Timeout ==
    /\ phase = "running"
    /\ clock >= attemptDue
    /\ ~expirySelected
    /\ ~timeoutHandled
    /\ timeoutHandled' = TRUE
    /\ timerWinner' = "attempt"
    /\ phase' = "halted"
    /\ uncertain' = TRUE
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, inboxCount, resultCount, resultClaimNo,
                    staleRejected, losses, lastReclaimAt, lastReclaimDue,
                    expirySelected, cancelRequested, cancelGraceDue,
                    reclaimOutcome, timeoutRecheckWitness,
                    safeReclaimWitness>>

CancelRequest ==
    /\ phase = "running"
    /\ cancelRequested = FALSE
    /\ cancelRequested' = TRUE
    /\ UNCHANGED <<mode, clock, phase, claimNo, oldClaimNo, attempt,
                    claimDue, attemptDue, timeoutHandled, inboxCount,
                    resultCount, resultClaimNo, staleRejected, losses,
                    uncertain, lastReclaimAt, lastReclaimDue, timerWinner,
                    expirySelected, cancelGraceDue, reclaimOutcome,
                    timeoutRecheckWitness, safeReclaimWitness>>

Cancel ==
    /\ (phase = "running" \/ phase = "checking")
    /\ phase' = "cancelled"
    /\ timerWinner' = "cancel"
    /\ expirySelected' = FALSE
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, timeoutHandled, inboxCount, resultCount,
                    resultClaimNo, staleRejected, losses, uncertain,
                    lastReclaimAt, lastReclaimDue,
                    cancelRequested, cancelGraceDue, reclaimOutcome,
                    timeoutRecheckWitness, safeReclaimWitness>>

Deliver ==
    /\ phase = "running"
    /\ ~expirySelected
    /\ clock < claimDue
    /\ clock < attemptDue
    /\ inboxCount = 0
    /\ inboxCount' = 1
    /\ resultCount' = 1
    /\ resultClaimNo' = claimNo
    /\ phase' = "done"
    /\ timerWinner' = "claim"
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, timeoutHandled, staleRejected, losses,
                    uncertain, lastReclaimAt, lastReclaimDue,
                    expirySelected, cancelRequested, cancelGraceDue,
                    reclaimOutcome, timeoutRecheckWitness,
                    safeReclaimWitness>>

Stale ==
    /\ phase = "running"
    /\ oldClaimNo > 0
    /\ oldClaimNo < claimNo
    /\ staleRejected = FALSE
    /\ staleRejected' = TRUE
    /\ UNCHANGED <<mode, clock, phase, claimNo, oldClaimNo, attempt,
                    claimDue, attemptDue, timeoutHandled, inboxCount,
                    resultCount, resultClaimNo, losses, uncertain,
                    lastReclaimAt, lastReclaimDue, timerWinner,
                    expirySelected, cancelRequested, cancelGraceDue,
                    reclaimOutcome, timeoutRecheckWitness,
                    safeReclaimWitness>>

TypeOK ==
    /\ mode \in Modes
    /\ clock \in 0..MaxClock
    /\ phase \in Phases
    /\ claimNo \in 0..(LossCap + 1)
    /\ oldClaimNo \in 0..LossCap
    /\ attempt \in 0..1
    /\ claimDue \in Nat
    /\ attemptDue \in Nat
    /\ timeoutHandled \in BOOLEAN
    /\ inboxCount \in 0..1
    /\ resultCount \in 0..1
    /\ resultClaimNo \in 0..(LossCap + 1)
    /\ staleRejected \in BOOLEAN
    /\ losses \in 0..LossCap
    /\ uncertain \in BOOLEAN
    /\ lastReclaimAt \in Nat
    /\ lastReclaimDue \in Nat
    /\ timerWinner \in Winners
    /\ expirySelected \in BOOLEAN
    /\ cancelRequested \in BOOLEAN
    /\ cancelGraceDue \in Nat
    /\ reclaimOutcome \in Outcomes
    /\ timeoutRecheckWitness \in BOOLEAN
    /\ safeReclaimWitness \in BOOLEAN

ResultClaimIsCurrent == resultCount = 0 \/ resultClaimNo = claimNo
OneInboxResult == inboxCount <= 1
StaleTokenRejected == staleRejected => resultClaimNo # oldClaimNo
LossBound == losses <= LossCap
NeverNoSecondAttempt == mode = "never" => attempt <= 1
NoSecondAttemptWithoutRepeat == attempt > 1 => mode # "never"
UncertainStops == uncertain => phase = "halted"
NoRequeueAfterCap == losses = LossCap => reclaimOutcome = "worker_lost" \/ reclaimOutcome = "safe_reclaim"
ClaimExpiryBeforeAttemptTimeout == lastReclaimAt = 0 \/ lastReclaimAt < lastReclaimDue
TimerWinnerMatchesState ==
    /\ (timerWinner = "attempt" => timeoutHandled)
    /\ (timerWinner = "cap" => losses = LossCap /\ phase = "halted")
    /\ (timerWinner = "cancel" => phase = "cancelled")
    /\ (timerWinner = "claim" => claimNo > 0)
    /\ (timerWinner = "claim" /\ lastReclaimAt # 0 => lastReclaimAt < lastReclaimDue)
TimeoutRecheckOutcome == timeoutRecheckWitness => reclaimOutcome = "timeout_recheck" \/ reclaimOutcome = "cancel_grace"
SafeReclaimOutcome == safeReclaimWitness => reclaimOutcome = "safe_reclaim"
LastReclaimDeadline == lastReclaimAt = 0 \/ lastReclaimAt < lastReclaimDue
SelectionCleared == expirySelected => phase = "running"

Next == Tick \/ Claim \/ SelectExpiry \/ ReclaimTimeout \/ ReclaimCancelGrace \/ ReclaimWorkerLost \/ ReclaimSafe \/ CheckedRetry \/ Timeout \/ CancelRequest \/ Cancel \/ Deliver \/ Stale
Spec == Init /\ [][Next]_vars
====
