---- MODULE FlowLocalHandoff ----
EXTENDS Naturals, TLC

Modes == {"safe", "check_first", "never"}
Phases == {"queued", "local_running", "remote_ready", "checking", "remote_running", "done", "halted"}
ClaimCap == 2
MaxClock == 5

VARIABLES mode, clock, phase, owner, claims, localStarts, remoteStarts,
          fence, localFence, remoteFence, winner, localResult, remoteResult,
          remoteAccepted, lossHandled, commitFence, staleCommitRejected,
          uncheckedWinner
vars == <<mode, clock, phase, owner, claims, localStarts, remoteStarts,
           fence, localFence, remoteFence, winner, localResult, remoteResult,
           remoteAccepted, lossHandled, commitFence, staleCommitRejected,
           uncheckedWinner>>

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

Tick ==
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<mode, phase, owner, claims, localStarts, remoteStarts,
                    fence, localFence, remoteFence, winner, localResult,
                    remoteResult, remoteAccepted, lossHandled, commitFence,
                    staleCommitRejected, uncheckedWinner>>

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
                    staleCommitRejected, uncheckedWinner>>

LoseOwner ==
    /\ phase = "local_running"
    /\ owner = "local"
    /\ ~lossHandled
    /\ lossHandled' = TRUE
    /\ owner' = "none"
    /\ phase' = IF mode = "never" THEN "halted"
                ELSE IF mode = "check_first" THEN "checking"
                ELSE "remote_ready"
    /\ UNCHANGED <<mode, clock, claims, localStarts, remoteStarts, fence,
                    localFence, remoteFence, winner, localResult, remoteResult,
                    remoteAccepted, commitFence, staleCommitRejected,
                    uncheckedWinner>>

CheckFirst ==
    /\ mode = "check_first"
    /\ phase = "checking"
    /\ phase' = "remote_ready"
    /\ UNCHANGED <<mode, clock, owner, claims, localStarts, remoteStarts,
                    fence, localFence, remoteFence, winner, localResult,
                    remoteResult, remoteAccepted, lossHandled, commitFence,
                    staleCommitRejected, uncheckedWinner>>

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
                    staleCommitRejected, uncheckedWinner>>

LocalCommit ==
    /\ phase = "local_running"
    /\ owner = "local"
    /\ ~localResult
    /\ localFence = fence
    /\ phase' = "done"
    /\ owner' = "none"
    /\ winner' = "local"
    /\ localResult' = TRUE
    /\ commitFence' = localFence
    /\ uncheckedWinner' = "local"
    /\ UNCHANGED <<mode, clock, claims, localStarts, remoteStarts, fence,
                    localFence, remoteFence, remoteResult, remoteAccepted,
                    lossHandled, staleCommitRejected>>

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
                    staleCommitRejected>>

StaleCommit ==
    /\ phase = "done"
    /\ remoteAccepted
    /\ ~staleCommitRejected
    /\ ~localResult
    /\ \/ /\ localFence = commitFence
          /\ winner' = "local"
          /\ commitFence' = localFence
       \/ /\ localFence # commitFence
          /\ UNCHANGED <<winner, commitFence>>
    /\ staleCommitRejected' = TRUE
    /\ localResult' = TRUE
    /\ uncheckedWinner' = "local"
    /\ UNCHANGED <<mode, clock, phase, owner, claims, localStarts, remoteStarts,
                    fence, localFence, remoteFence, remoteResult, remoteAccepted,
                    lossHandled>>

Next == Tick \/ StartLocal \/ LoseOwner \/ CheckFirst \/ StartRemote
        \/ LocalCommit \/ RemoteCommit \/ StaleCommit

TypeOK ==
    /\ mode \in Modes
    /\ clock \in 0..MaxClock
    /\ phase \in Phases
    /\ owner \in {"none", "local", "remote"}
    /\ claims \in 0..ClaimCap
    /\ localStarts \in 0..1
    /\ remoteStarts \in 0..1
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

ClaimsEqualStarts == claims = localStarts + remoteStarts
ClaimsNeverExceedCap == claims <= ClaimCap
FenceEqualsClaims == fence = claims
LocalFenceCaptured == localStarts = 1 => localFence > 0 /\ localFence <= fence
RemoteFenceCaptured == remoteStarts = 1 => remoteFence > 0 /\ remoteFence <= fence
NoPhantomRecoveryClaim ==
    phase \in {"remote_ready", "checking", "remote_running", "done", "halted"}
        => claims = localStarts + remoteStarts
NeverStops == mode = "never" /\ lossHandled => phase = "halted"
CheckFirstDoesNotClaim == (mode = "check_first" /\ phase = "remote_ready") => claims = 1
SafeRecoveryDoesNotClaim == (mode = "safe" /\ phase = "remote_ready") => claims = 1
RemoteNeedsRealStart == phase = "remote_running" => remoteStarts = 1
RemoteAcceptanceNeedsStart == remoteAccepted => remoteStarts = 1
LocalWinnerFence == winner = "local" => commitFence = localFence /\ localFence = fence
WinnerFenceRecorded == winner = "remote" => commitFence = remoteFence
RemoteWinnerStable == remoteAccepted => winner = "remote" /\ remoteResult
StaleFenceOutranked == remoteAccepted => remoteFence > localFence /\ commitFence = remoteFence
StaleCommitProtectsWinner ==
    staleCommitRejected =>
      /\ winner = "remote"
      /\ remoteResult
      /\ commitFence = remoteFence
      /\ commitFence > localFence
      /\ uncheckedWinner = "local"
AcceptedLocalMatchesGhost == winner = "local" => uncheckedWinner = "local"

Safety == TypeOK /\ ClaimsEqualStarts /\ ClaimsNeverExceedCap
          /\ FenceEqualsClaims /\ LocalFenceCaptured /\ RemoteFenceCaptured
          /\ NoPhantomRecoveryClaim /\ NeverStops /\ CheckFirstDoesNotClaim
          /\ SafeRecoveryDoesNotClaim /\ RemoteNeedsRealStart
          /\ RemoteAcceptanceNeedsStart /\ LocalWinnerFence
          /\ WinnerFenceRecorded /\ RemoteWinnerStable /\ StaleFenceOutranked
          /\ StaleCommitProtectsWinner /\ AcceptedLocalMatchesGhost

Spec == Init /\ [][Next]_vars
THEOREM Spec => []Safety
====
