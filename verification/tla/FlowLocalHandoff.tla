---- MODULE FlowLocalHandoff ----
EXTENDS Naturals, TLC

Modes == {"safe", "check_first", "never"}
Phases == {"queued", "local_running", "remote_ready", "checking", "remote_running", "done", "halted"}
ClaimCap == 2
MaxClock == 5

VARIABLES mode, clock, phase, owner, claims, localStarts, remoteStarts,
          winner, localResult, remoteResult, staleOwnerResult, lossHandled,
          remoteAccepted, lateLocalSeen
vars == <<mode, clock, phase, owner, claims, localStarts, remoteStarts,
           winner, localResult, remoteResult, staleOwnerResult, lossHandled,
           remoteAccepted, lateLocalSeen>>

Init ==
    /\ mode \in Modes
    /\ clock = 0
    /\ phase = "queued"
    /\ owner = "none"
    /\ claims = 0
    /\ localStarts = 0
    /\ remoteStarts = 0
    /\ winner = "none"
    /\ localResult = FALSE
    /\ remoteResult = FALSE
    /\ staleOwnerResult = FALSE
    /\ lossHandled = FALSE
    /\ remoteAccepted = FALSE
    /\ lateLocalSeen = FALSE

Tick ==
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<mode, phase, owner, claims, localStarts, remoteStarts,
                    winner, localResult, remoteResult, staleOwnerResult, lossHandled,
                    remoteAccepted, lateLocalSeen>>

StartLocal ==
    /\ phase = "queued"
    /\ claims < ClaimCap
    /\ phase' = "local_running"
    /\ owner' = "local"
    /\ claims' = claims + 1
    /\ localStarts' = localStarts + 1
    /\ UNCHANGED <<mode, clock, remoteStarts, winner, localResult,
                    remoteResult, staleOwnerResult, lossHandled, remoteAccepted,
                    lateLocalSeen>>

LoseOwner ==
    /\ phase = "local_running"
    /\ owner = "local"
    /\ ~lossHandled
    /\ lossHandled' = TRUE
    /\ owner' = "none"
    /\ phase' = IF mode = "never" THEN "halted"
                ELSE IF mode = "check_first" THEN "checking"
                ELSE "remote_ready"
    /\ UNCHANGED <<mode, clock, claims, localStarts, remoteStarts, winner,
                    localResult, remoteResult, staleOwnerResult, remoteAccepted,
                    lateLocalSeen>>

CheckFirst ==
    /\ mode = "check_first"
    /\ phase = "checking"
    /\ phase' = "remote_ready"
    /\ UNCHANGED <<mode, clock, owner, claims, localStarts, remoteStarts,
                    winner, localResult, remoteResult, staleOwnerResult, lossHandled,
                    remoteAccepted, lateLocalSeen>>

StartRemote ==
    /\ phase = "remote_ready"
    /\ claims < ClaimCap
    /\ phase' = "remote_running"
    /\ owner' = "remote"
    /\ claims' = claims + 1
    /\ remoteStarts' = remoteStarts + 1
    /\ UNCHANGED <<mode, clock, localStarts, winner, localResult,
                    remoteResult, staleOwnerResult, lossHandled, remoteAccepted,
                    lateLocalSeen>>

LocalResult ==
    /\ phase = "local_running"
    /\ owner = "local"
    /\ phase' = "done"
    /\ winner' = "local"
    /\ localResult' = TRUE
    /\ UNCHANGED <<mode, clock, owner, claims, localStarts, remoteStarts,
                    remoteResult, staleOwnerResult, lossHandled, remoteAccepted,
                    lateLocalSeen>>

RemoteResult ==
    /\ phase = "remote_running"
    /\ owner = "remote"
    /\ phase' = "done"
    /\ winner' = "remote"
    /\ remoteResult' = TRUE
    /\ remoteAccepted' = TRUE
    /\ UNCHANGED <<mode, clock, owner, claims, localStarts, remoteStarts,
                    localResult, staleOwnerResult, lossHandled, lateLocalSeen>>

LateLocalResult ==
    /\ phase = "done"
    /\ lossHandled
    /\ remoteAccepted
    /\ staleOwnerResult = FALSE
    /\ staleOwnerResult' = TRUE
    /\ lateLocalSeen' = TRUE
    /\ UNCHANGED <<mode, clock, phase, owner, claims, localStarts, remoteStarts,
                    winner, localResult, remoteResult, lossHandled,
                    remoteAccepted>>

Next == Tick \/ StartLocal \/ LoseOwner \/ CheckFirst \/ StartRemote
        \/ LocalResult \/ RemoteResult \/ LateLocalResult

TypeOK ==
    /\ mode \in Modes
    /\ clock \in 0..MaxClock
    /\ phase \in Phases
    /\ owner \in {"none", "local", "remote"}
    /\ claims \in 0..ClaimCap
    /\ localStarts \in 0..1
    /\ remoteStarts \in 0..1
    /\ winner \in {"none", "local", "remote"}
    /\ localResult \in BOOLEAN
    /\ remoteResult \in BOOLEAN
    /\ staleOwnerResult \in BOOLEAN
    /\ lossHandled \in BOOLEAN
    /\ remoteAccepted \in BOOLEAN
    /\ lateLocalSeen \in BOOLEAN

ClaimsEqualStarts == claims = localStarts + remoteStarts
ClaimsNeverExceedCap == claims <= ClaimCap
NoPhantomRecoveryClaim ==
    phase \in {"remote_ready", "checking", "remote_running", "done", "halted"}
        => claims = localStarts + remoteStarts
NeverStops == mode = "never" /\ lossHandled => phase = "halted"
CheckFirstDoesNotClaim == (mode = "check_first" /\ phase = "remote_ready") => claims = 1
SafeRecoveryDoesNotClaim == (mode = "safe" /\ phase = "remote_ready") => claims = 1
RemoteNeedsRealStart == phase = "remote_running" => remoteStarts = 1
LateLocalCannotOverwrite == staleOwnerResult => winner = "remote"
RemoteWinnerStable == remoteAccepted => winner = "remote" /\ remoteResult
LateLocalHistoryPreserved == lateLocalSeen => remoteAccepted /\ winner = "remote"
RemoteAcceptanceNeedsStart == remoteAccepted => remoteStarts = 1

Safety == TypeOK /\ ClaimsEqualStarts /\ ClaimsNeverExceedCap
          /\ NoPhantomRecoveryClaim /\ NeverStops /\ CheckFirstDoesNotClaim
          /\ SafeRecoveryDoesNotClaim /\ RemoteNeedsRealStart
          /\ LateLocalCannotOverwrite /\ RemoteWinnerStable
          /\ LateLocalHistoryPreserved /\ RemoteAcceptanceNeedsStart

Spec == Init /\ [][Next]_vars
THEOREM Spec => []Safety
====
