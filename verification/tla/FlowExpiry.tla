---- MODULE FlowExpiry ----
EXTENDS Naturals, TLC

Modes == {"safe", "check_first", "never"}
Phases == {"queued", "running", "checking", "done", "halted", "cancelled"}
Winners == {"none", "claim", "attempt", "cap", "cancel"}
MaxClock == 8
LossCap == 4

VARIABLES mode, clock, phase, claimNo, oldClaimNo, attempt,
          claimDue, attemptDue, timeoutHandled, inboxCount,
          resultCount, resultClaimNo, staleRejected, losses, uncertain,
          lastReclaimAt, lastReclaimDue, timerWinner
vars == <<mode, clock, phase, claimNo, oldClaimNo, attempt,
           claimDue, attemptDue, timeoutHandled, inboxCount,
           resultCount, resultClaimNo, staleRejected, losses, uncertain,
           lastReclaimAt, lastReclaimDue, timerWinner>>

Init ==
    /\ mode \in Modes
    /\ clock = 0
    /\ phase = "queued"
    /\ claimNo = 0
    /\ oldClaimNo = 0
    /\ attempt = 0
    /\ claimDue = 2
    /\ attemptDue = 7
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

Tick ==
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<mode, phase, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, timeoutHandled, inboxCount, resultCount,
                    resultClaimNo, staleRejected, losses, uncertain,
                    lastReclaimAt, lastReclaimDue, timerWinner>>

Claim ==
    /\ phase = "queued"
    /\ phase' = "running"
    /\ claimNo' = 1
    /\ attempt' = 1
    /\ claimDue' = clock + 2
    /\ attemptDue' = clock + 7
    /\ UNCHANGED <<mode, clock, oldClaimNo, timeoutHandled, inboxCount,
                    resultCount, resultClaimNo, staleRejected, losses,
                    uncertain, lastReclaimAt, lastReclaimDue, timerWinner>>

Reclaim ==
    /\ phase = "running"
    /\ clock >= claimDue
    /\ clock < attemptDue
    /\ ~timeoutHandled
    /\ losses < LossCap
    /\ oldClaimNo' = claimNo
    /\ claimNo' = claimNo + 1
    /\ losses' = losses + 1
    /\ lastReclaimAt' = clock
    /\ lastReclaimDue' = attemptDue
    /\ claimDue' = clock + 2
    /\ timerWinner' = "claim"
    /\ phase' = IF mode = "safe" THEN "running"
                ELSE IF mode = "check_first" THEN "checking"
                ELSE "halted"
    /\ uncertain' = IF mode = "never" THEN TRUE ELSE uncertain
    /\ UNCHANGED <<mode, clock, attempt, attemptDue, timeoutHandled,
                    inboxCount, resultCount, resultClaimNo, staleRejected>>

CapExpiry ==
    /\ phase = "running"
    /\ clock >= claimDue
    /\ clock < attemptDue
    /\ losses = LossCap
    /\ timerWinner' = "cap"
    /\ phase' = "halted"
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, timeoutHandled, inboxCount, resultCount,
                    resultClaimNo, staleRejected, losses, uncertain,
                    lastReclaimAt, lastReclaimDue>>

CheckedRetry ==
    /\ mode = "check_first"
    /\ phase = "checking"
    /\ clock < attemptDue
    /\ phase' = "running"
    /\ claimDue' = clock + 2
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, attemptDue,
                    timeoutHandled, inboxCount, resultCount, staleRejected,
                    resultClaimNo, losses, uncertain, lastReclaimAt,
                    lastReclaimDue, timerWinner>>

Timeout ==
    /\ (phase = "running" \/ phase = "checking")
    /\ clock >= attemptDue
    /\ ~timeoutHandled
    /\ timeoutHandled' = TRUE
    /\ timerWinner' = "attempt"
    /\ phase' = "halted"
    /\ uncertain' = TRUE
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, inboxCount, resultCount, resultClaimNo,
                    staleRejected, losses, lastReclaimAt, lastReclaimDue>>

Cancel ==
    /\ (phase = "running" \/ phase = "checking")
    /\ phase' = "cancelled"
    /\ timerWinner' = "cancel"
    /\ UNCHANGED <<mode, clock, claimNo, oldClaimNo, attempt, claimDue,
                    attemptDue, timeoutHandled, inboxCount, resultCount,
                    resultClaimNo, staleRejected, losses, uncertain,
                    lastReclaimAt, lastReclaimDue>>

Deliver ==
    /\ phase = "running"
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
                    uncertain, lastReclaimAt, lastReclaimDue>>

Stale ==
    /\ phase = "running"
    /\ oldClaimNo > 0
    /\ oldClaimNo < claimNo
    /\ staleRejected = FALSE
    /\ staleRejected' = TRUE
    /\ UNCHANGED <<mode, clock, phase, claimNo, oldClaimNo, attempt,
                    claimDue, attemptDue, timeoutHandled, inboxCount,
                    resultCount, resultClaimNo, losses, uncertain,
                    lastReclaimAt, lastReclaimDue, timerWinner>>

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

ClaimExpiryBeforeAttemptTimeout == lastReclaimAt = 0 \/ lastReclaimAt < lastReclaimDue
ResultClaimIsCurrent == resultCount = 0 \/ resultClaimNo = claimNo
OneInboxResult == inboxCount <= 1
StaleTokenRejected == staleRejected => resultClaimNo # oldClaimNo
LossBound == losses <= LossCap
NeverNoSecondAttempt == mode = "never" => attempt <= 1
NoSecondAttemptWithoutRepeat == attempt > 1 => mode # "never"
UncertainStops == uncertain => phase = "halted"
ReclaimWitness == ClaimExpiryBeforeAttemptTimeout
NoRequeueAfterCap == losses = LossCap => claimNo <= LossCap + 1
TimerWinnerMatchesState ==
    /\ (timerWinner = "attempt" => timeoutHandled)
    /\ (timerWinner = "cap" => losses = LossCap /\ phase = "halted")
    /\ (timerWinner = "cancel" => phase = "cancelled")
    /\ (timerWinner = "claim" => claimNo > 0)
    /\ (timerWinner = "claim" /\ lastReclaimAt # 0 => lastReclaimAt < lastReclaimDue)

Next == Tick \/ Claim \/ Reclaim \/ CapExpiry \/ CheckedRetry \/ Timeout \/ Cancel \/ Deliver \/ Stale
Spec == Init /\ [][Next]_vars
====
