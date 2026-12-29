---- MODULE FlowLocalHandoff ----
EXTENDS Naturals, TLC

Modes == {"safe", "check_first", "never"}
Phases == {"queued", "local_running", "remote_ready", "checking", "remote_running", "done", "halted"}
ClaimCap == 5
MaxClock == 5

VARIABLES mode, clock, phase, owner, claims, localStarts, remoteStarts,
          fence, localFence, remoteFence, winner, localResult, remoteResult,
          remoteAccepted, lossHandled, commitFence, staleCommitRejected,
          uncheckedWinner, durableDone, uncertainInbox, dedupeHit, rollbackCount
vars == <<mode, clock, phase, owner, claims, localStarts, remoteStarts,
           fence, localFence, remoteFence, winner, localResult, remoteResult,
           remoteAccepted, lossHandled, commitFence, staleCommitRejected,
           uncheckedWinner, durableDone, uncertainInbox, dedupeHit, rollbackCount>>

Init ==
    /\ mode \in Modes
    /\ clock = 0
    /\ phase = "queued"
    /\ owner = "none"
    /\ claims = 0
    /\ localStarts = 0
    /\ remoteStarts = 0
    /\ fence = 0
    /\ localFence = 0
    /\ remoteFence = 0
    /\ winner = "none"
    /\ localResult = FALSE
    /\ remoteResult = FALSE
    /\ remoteAccepted = FALSE
    /\ lossHandled = FALSE
    /\ commitFence = 0
    /\ staleCommitRejected = FALSE
    /\ uncheckedWinner = "none"
    /\ durableDone = FALSE
    /\ uncertainInbox = 0
    /\ dedupeHit = FALSE
    /\ rollbackCount = 0

Tick ==
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<mode, phase, owner, claims, localStarts, remoteStarts,
                    fence, localFence, remoteFence, winner, localResult,
                    remoteResult, remoteAccepted, lossHandled, commitFence,
                    staleCommitRejected, uncheckedWinner, durableDone,
                    uncertainInbox, dedupeHit, rollbackCount>>

StartLocal ==
    /\ phase = "queued"
    /\ claims < ClaimCap
    /\ phase' = "local_running"
    /\ owner' = "local"
    /\ claims' = claims + 1
    /\ localStarts' = localStarts + 1
    /\ fence' = fence + 1
    /\ localFence' = fence + 1
    /\ UNCHANGED <<mode, clock, remoteStarts, remoteFence, winner, localResult,
                    remoteResult, remoteAccepted, lossHandled, commitFence,
                    staleCommitRejected, uncheckedWinner, durableDone,
                    uncertainInbox, dedupeHit, rollbackCount>>

LoseOwner ==
    /\ phase = "local_running"
    /\ owner = "local"
    /\ ~lossHandled
    /\ lossHandled' = TRUE
    /\ owner' = "none"
    /\ IF mode = "never" THEN
            /\ phase' = "halted"
            /\ durableDone' = TRUE
            /\ uncertainInbox' = 1
            /\ rollbackCount' = rollbackCount + 1
        ELSE
            /\ phase' = IF mode = "check_first" THEN "checking" ELSE "remote_ready"
            /\ UNCHANGED <<durableDone, uncertainInbox, rollbackCount>>
    /\ UNCHANGED <<mode, clock, claims, localStarts, remoteStarts, fence,
                    localFence, remoteFence, winner, localResult, remoteResult,
                    remoteAccepted, commitFence, staleCommitRejected,
                    uncheckedWinner, dedupeHit>>

CheckFirst ==
    /\ mode = "check_first"
    /\ phase = "checking"
    /\ phase' = "remote_ready"
    /\ UNCHANGED <<mode, clock, owner, claims, localStarts, remoteStarts,
                    fence, localFence, remoteFence, winner, localResult,
                    remoteResult, remoteAccepted, lossHandled, commitFence,
                    staleCommitRejected, uncheckedWinner, durableDone,
                    uncertainInbox, dedupeHit, rollbackCount>>

StartRemote ==
    /\ phase = "remote_ready"
    /\ claims < ClaimCap
    /\ phase' = "remote_running"
    /\ owner' = "remote"
    /\ claims' = claims + 1
    /\ remoteStarts' = remoteStarts + 1
    /\ fence' = fence + 1
    /\ remoteFence' = fence + 1
    /\ UNCHANGED <<mode, clock, localStarts, localFence, winner, localResult,
                    remoteResult, remoteAccepted, lossHandled, commitFence,
                    staleCommitRejected, uncheckedWinner, durableDone,
                    uncertainInbox, dedupeHit, rollbackCount>>

LocalCommit ==
    /\ phase = "local_running"
    /\ owner = "local"
    /\ ~localResult
    /\ localFence = fence
    /\ phase' = "done"
    /\ owner' = "none"
    /\ winner' = "local"
    /\ localResult' = TRUE
    /\ durableDone' = TRUE
    /\ commitFence' = localFence
    /\ uncheckedWinner' = "local"
    /\ UNCHANGED <<mode, clock, claims, localStarts, remoteStarts, fence,
                    localFence, remoteFence, remoteResult, remoteAccepted,
                    lossHandled, staleCommitRejected, uncertainInbox,
                    dedupeHit, rollbackCount>>

RemoteCommit ==
    /\ phase = "remote_running"
    /\ owner = "remote"
    /\ phase' = "done"
    /\ owner' = "none"
    /\ winner' = "remote"
    /\ remoteResult' = TRUE
    /\ remoteAccepted' = TRUE
    /\ commitFence' = remoteFence
    /\ uncheckedWinner' = "remote"
    /\ UNCHANGED <<mode, clock, claims, localStarts, remoteStarts, fence,
                    localFence, remoteFence, localResult, lossHandled,
                    staleCommitRejected, durableDone, uncertainInbox,
                    dedupeHit, rollbackCount>>

DurableDedupe ==
    /\ mode = "never"
    /\ phase = "halted"
    /\ durableDone
    /\ uncertainInbox = 1
    /\ remoteStarts = 0
    /\ uncertainInbox' = 0
    /\ dedupeHit' = TRUE
    /\ phase' = "done"
    /\ winner' = "local"
    /\ localResult' = TRUE
    /\ commitFence' = localFence
    /\ uncheckedWinner' = "local"
    /\ UNCHANGED <<mode, clock, owner, claims, localStarts, remoteStarts,
                    fence, localFence, remoteFence, remoteResult,
                    remoteAccepted, lossHandled, staleCommitRejected,
                    durableDone, rollbackCount>>

StaleCommit ==
    /\ phase = "done"
    /\ uncertainInbox = 0
    /\ durableDone
    /\ winner = "local"
    /\ ~staleCommitRejected
    /\ staleCommitRejected' = TRUE
    /\ UNCHANGED <<mode, clock, phase, owner, claims, localStarts, remoteStarts,
                    fence, localFence, remoteFence, winner, localResult,
                    remoteResult, remoteAccepted, lossHandled, commitFence,
                    uncheckedWinner, durableDone, uncertainInbox, dedupeHit,
                    rollbackCount>>

Next == Tick \/ StartLocal \/ LoseOwner \/ CheckFirst \/ StartRemote
        \/ LocalCommit \/ RemoteCommit \/ DurableDedupe \/ StaleCommit

TypeOK ==
    /\ mode \in Modes
    /\ clock \in 0..MaxClock
    /\ phase \in Phases
    /\ owner \in {"none", "local", "remote"}
    /\ claims \in 0..ClaimCap
    /\ localStarts \in 0..ClaimCap
    /\ remoteStarts \in 0..ClaimCap
    /\ fence \in 0..ClaimCap
    /\ localFence \in 0..ClaimCap
    /\ remoteFence \in 0..ClaimCap
    /\ winner \in {"none", "local", "remote"}
    /\ localResult \in BOOLEAN
    /\ remoteResult \in BOOLEAN
    /\ remoteAccepted \in BOOLEAN
    /\ lossHandled \in BOOLEAN
    /\ commitFence \in 0..ClaimCap
    /\ staleCommitRejected \in BOOLEAN
    /\ uncheckedWinner \in {"none", "local", "remote"}
    /\ durableDone \in BOOLEAN
    /\ uncertainInbox \in 0..1
    /\ dedupeHit \in BOOLEAN
    /\ rollbackCount \in 0..1

ClaimsEqualStarts == claims = localStarts + remoteStarts
ClaimsNeverExceedCap == claims <= ClaimCap
FenceEqualsClaims == fence = claims
LocalFenceCaptured == localStarts = 1 => localFence > 0 /\ localFence <= fence
RemoteFenceCaptured == remoteStarts = 1 => remoteFence > 0 /\ remoteFence <= fence
NoPhantomRecoveryClaim ==
    phase \in {"remote_ready", "checking", "remote_running", "done", "halted"}
        => claims = localStarts + remoteStarts
NeverStops == mode = "never" /\ lossHandled => phase \in {"halted", "done"}
CheckFirstDoesNotClaim == (mode = "check_first" /\ phase = "remote_ready") => claims = 1
SafeRecoveryDoesNotClaim == (mode = "safe" /\ phase = "remote_ready") => claims = 1
RemoteNeedsRealStart == phase = "remote_running" => remoteStarts > 0
RemoteAcceptanceNeedsStart == remoteAccepted => remoteStarts > 0
LocalWinnerFence == winner = "local" => commitFence = localFence /\ localFence = fence
WinnerFenceRecorded == winner = "remote" => commitFence = remoteFence
RemoteWinnerStable == remoteAccepted => winner = "remote" /\ remoteResult
StaleFenceOutranked == remoteAccepted => remoteFence > localFence /\ commitFence = remoteFence
StaleCommitProtectsWinner == staleCommitRejected => winner = "local" /\ durableDone
AcceptedLocalMatchesGhost == winner = "local" => uncheckedWinner = "local"
NeverHasSingleUncertain == mode = "never" => uncertainInbox \in 0..1
NeverNoTakeoverAttempt == mode = "never" => remoteStarts = 0
DedupeRequiresDurableDone == dedupeHit => durableDone /\ localResult /\ uncertainInbox = 0
RollbackRecorded == rollbackCount = 1 => lossHandled /\ durableDone

DurableDedupeWitness ==
    mode = "never" /\ phase = "done" /\ durableDone /\ dedupeHit
    /\ uncertainInbox = 0 /\ localStarts = 1 /\ remoteStarts = 0
    /\ rollbackCount = 1

Safety == TypeOK /\ ClaimsEqualStarts /\ ClaimsNeverExceedCap
          /\ FenceEqualsClaims /\ LocalFenceCaptured /\ RemoteFenceCaptured
          /\ NoPhantomRecoveryClaim /\ NeverStops /\ CheckFirstDoesNotClaim
          /\ SafeRecoveryDoesNotClaim /\ RemoteNeedsRealStart
          /\ RemoteAcceptanceNeedsStart /\ LocalWinnerFence
          /\ WinnerFenceRecorded /\ RemoteWinnerStable /\ StaleFenceOutranked
          /\ StaleCommitProtectsWinner /\ AcceptedLocalMatchesGhost
          /\ NeverHasSingleUncertain /\ NeverNoTakeoverAttempt
          /\ DedupeRequiresDurableDone /\ RollbackRecorded

Spec == Init /\ [][Next]_vars
THEOREM Spec => []Safety
====
