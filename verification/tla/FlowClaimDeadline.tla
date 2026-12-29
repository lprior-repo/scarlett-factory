---- MODULE FlowClaimDeadline ----
EXTENDS Naturals, TLC

CONSTANTS MaxClock, ClaimLease, AttemptTimeout
Owners == {"local", "remote"}
Phases == {"idle", "running", "terminal"}
Outcomes == {"none", "success", "timed_out"}

VARIABLES clock, shardOwner, phase, claimEpoch, claimOwner, claimDue, attemptDue,
          outcome, resultSeen, resultEpoch, timerSeen, timerEpoch,
          renewSeen, renewEpoch, lateRenewRejected, lateCommitRejected, commitAt
vars == <<clock, shardOwner, phase, claimEpoch, claimOwner, claimDue, attemptDue,
           outcome, resultSeen, resultEpoch, timerSeen, timerEpoch,
           renewSeen, renewEpoch, lateRenewRejected, lateCommitRejected, commitAt>>

Init ==
    /\ clock = 0
    /\ shardOwner = "local"
    /\ phase = "idle"
    /\ claimEpoch = 0
    /\ claimOwner = "remote"
    /\ claimDue = 0
    /\ attemptDue = 0
    /\ outcome = "none"
    /\ resultSeen = FALSE
    /\ resultEpoch = 0
    /\ timerSeen = FALSE
    /\ timerEpoch = 0
    /\ renewSeen = FALSE
    /\ renewEpoch = 0
    /\ lateRenewRejected = FALSE
    /\ lateCommitRejected = FALSE
    /\ commitAt = 0

Tick ==
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<shardOwner, phase, claimEpoch, claimOwner, claimDue, attemptDue,
                    outcome, resultSeen, resultEpoch, timerSeen, timerEpoch,
                    renewSeen, renewEpoch, lateRenewRejected, lateCommitRejected, commitAt>>

Claim ==
    /\ phase = "idle"
    /\ shardOwner = "local"
    /\ claimEpoch' = claimEpoch + 1
    /\ claimOwner' = "remote"
    /\ claimDue' = clock + ClaimLease
    /\ attemptDue' = clock + AttemptTimeout
    /\ phase' = "running"
    /\ outcome' = "none"
    /\ resultSeen' = FALSE
    /\ resultEpoch' = 0
    /\ timerSeen' = FALSE
    /\ timerEpoch' = 0
    /\ renewSeen' = FALSE
    /\ renewEpoch' = 0
    /\ commitAt' = 0
    /\ UNCHANGED <<clock, shardOwner, lateRenewRejected, lateCommitRejected>>

Handoff ==
    /\ phase = "running"
    /\ shardOwner' = IF shardOwner = "local" THEN "remote" ELSE "local"
    /\ UNCHANGED <<clock, phase, claimEpoch, claimOwner, claimDue, attemptDue,
                    outcome, resultSeen, resultEpoch, timerSeen, timerEpoch,
                    renewSeen, renewEpoch, lateRenewRejected, lateCommitRejected, commitAt>>

ObserveResult ==
    /\ phase = "running"
    /\ resultSeen = FALSE
    /\ resultSeen' = TRUE
    /\ resultEpoch' = claimEpoch
    /\ UNCHANGED <<clock, shardOwner, phase, claimEpoch, claimOwner, claimDue,
                    attemptDue, outcome, timerSeen, timerEpoch, renewSeen,
                    renewEpoch, lateRenewRejected, lateCommitRejected, commitAt>>

ObserveAttemptTimeout ==
    /\ phase = "running"
    /\ clock >= attemptDue
    /\ timerSeen = FALSE
    /\ timerSeen' = TRUE
    /\ timerEpoch' = claimEpoch
    /\ UNCHANGED <<clock, shardOwner, phase, claimEpoch, claimOwner, claimDue,
                    attemptDue, outcome, resultSeen, resultEpoch, renewSeen,
                    renewEpoch, lateRenewRejected, lateCommitRejected, commitAt>>

ConsumeResult ==
    /\ phase = "running"
    /\ resultSeen
    /\ resultEpoch = claimEpoch
    /\ shardOwner = "local"
    /\ clock < claimDue
    /\ clock < attemptDue
    /\ phase' = "terminal"
    /\ outcome' = "success"
    /\ commitAt' = clock
    /\ resultSeen' = FALSE
    /\ renewSeen' = FALSE
    /\ timerSeen' = FALSE
    /\ UNCHANGED <<clock, shardOwner, claimEpoch, claimOwner, claimDue, attemptDue,
                    resultEpoch, timerEpoch,
                    renewEpoch, lateRenewRejected, lateCommitRejected>>

RejectLateResult ==
    /\ phase = "running"
    /\ resultSeen
    /\ (resultEpoch # claimEpoch \/ clock >= attemptDue \/ shardOwner # "local")
    /\ lateCommitRejected' = TRUE
    /\ resultSeen' = FALSE
    /\ UNCHANGED <<clock, shardOwner, phase, claimEpoch, claimOwner, claimDue,
                    attemptDue, outcome, resultEpoch, timerSeen, timerEpoch,
                    renewSeen, renewEpoch, lateRenewRejected, commitAt>>

ConsumeTimeout ==
    /\ phase = "running"
    /\ timerSeen
    /\ timerEpoch = claimEpoch
    /\ clock >= attemptDue
    /\ phase' = "terminal"
    /\ outcome' = "timed_out"
    /\ timerSeen' = FALSE
    /\ renewSeen' = FALSE
    /\ resultSeen' = FALSE
    /\ UNCHANGED <<clock, shardOwner, claimEpoch, claimOwner, claimDue, attemptDue,
                    resultEpoch, timerEpoch,
                    renewEpoch, lateRenewRejected, lateCommitRejected, commitAt>>

ObserveRenew ==
    /\ phase = "running"
    /\ shardOwner = "local"
    /\ renewSeen = FALSE
    /\ renewSeen' = TRUE
    /\ renewEpoch' = claimEpoch
    /\ UNCHANGED <<clock, shardOwner, phase, claimEpoch, claimOwner, claimDue,
                    attemptDue, outcome, resultSeen, resultEpoch, timerSeen,
                    timerEpoch, lateRenewRejected, lateCommitRejected, commitAt>>

ConsumeRenew ==
    /\ phase = "running"
    /\ renewSeen
    /\ renewEpoch = claimEpoch
    /\ shardOwner = "local"
    /\ IF clock < claimDue
          THEN /\ claimDue' = clock + ClaimLease
               /\ renewSeen' = FALSE
               /\ lateRenewRejected' = lateRenewRejected
          ELSE /\ lateRenewRejected' = TRUE
               /\ renewSeen' = FALSE
               /\ claimDue' = claimDue
    /\ UNCHANGED <<clock, shardOwner, phase, claimEpoch, claimOwner, attemptDue,
                    outcome, resultSeen, resultEpoch, timerSeen, timerEpoch,
                    renewEpoch, lateCommitRejected, commitAt>>

RejectStaleRenew ==
    /\ phase = "running"
    /\ renewSeen
    /\ (renewEpoch # claimEpoch \/ shardOwner # "local")
    /\ lateRenewRejected' = TRUE
    /\ renewSeen' = FALSE
    /\ UNCHANGED <<clock, shardOwner, phase, claimEpoch, claimOwner, claimDue,
                    attemptDue, outcome, resultSeen, resultEpoch, timerSeen,
                    timerEpoch, renewEpoch, lateCommitRejected, commitAt>>

TerminalStutter ==
    /\ phase = "terminal"
    /\ UNCHANGED vars

Next == Tick \/ Claim \/ Handoff \/ ObserveResult \/ ObserveAttemptTimeout
        \/ ConsumeResult \/ RejectLateResult \/ ConsumeTimeout
        \/ ObserveRenew \/ ConsumeRenew \/ RejectStaleRenew \/ TerminalStutter

TypeOK ==
    /\ clock \in 0..MaxClock
    /\ shardOwner \in Owners
    /\ phase \in Phases
    /\ claimEpoch \in 0..(MaxClock + 1)
    /\ claimOwner = "remote"
    /\ claimDue \in Nat
    /\ attemptDue \in Nat
    /\ outcome \in Outcomes
    /\ resultSeen \in BOOLEAN
    /\ resultEpoch \in 0..(MaxClock + 1)
    /\ timerSeen \in BOOLEAN
    /\ timerEpoch \in 0..(MaxClock + 1)
    /\ renewSeen \in BOOLEAN
    /\ renewEpoch \in 0..(MaxClock + 1)
    /\ lateRenewRejected \in BOOLEAN
    /\ lateCommitRejected \in BOOLEAN

SingleTerminalOutcome ==
    phase = "terminal" => outcome \in {"success", "timed_out"}

TerminalIsFinal ==
    phase = "terminal" => outcome # "none"

NoLateRenewOrCommit ==
    /\ phase = "terminal" => ~renewSeen /\ ~resultSeen
    /\ phase = "terminal" => outcome # "none"

TimerObservationDoesNotCommit ==
    timerSeen /\ phase = "running" => outcome = "none"

RenewObservationDoesNotExtend ==
    renewSeen /\ phase = "running" => outcome = "none"

CommitRequiresLiveClaim ==
    outcome = "success" => commitAt < claimDue

TimeoutWinsAfterClaimExpiry ==
    phase = "terminal" /\ outcome = "timed_out" => clock >= attemptDue

NoOnTimeCommit ==
    phase = "terminal" /\ outcome = "success" /\ commitAt < claimDue

Spec == Init /\ [][Next]_vars
====
