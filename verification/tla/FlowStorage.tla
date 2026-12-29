---- MODULE FlowStorage ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Owners, Runs, MaxLeaseNo, MaxClock
NONE == "none"
Running == "running"
Finished == "finished"
Idle == "idle"
Prepared == "prepared"
Committed == "committed"
Launched == "launched"

VARIABLES clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
  batchState, batchOwner, batchLeaseNo, batchRun, batchAck,
  localLaunch, saveCount, staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount

vars == <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
  batchState, batchOwner, batchLeaseNo, batchRun, batchAck,
  localLaunch, saveCount, staleRejects, staleRejected, commitOwner,
  commitLeaseNo, commitUntil, commitClock, runSaveCount>>

Init ==
  /\ clock = 0
  /\ shardOwner = NONE
  /\ shardLeaseNo = 0
  /\ shardUntil = 0
  /\ runStatus = [r \in Runs |-> Running]
  /\ batchState = Idle
  /\ batchOwner = NONE
  /\ batchLeaseNo = 0
  /\ batchRun = CHOOSE r \in Runs : TRUE
  /\ batchAck = FALSE
  /\ localLaunch = FALSE
  /\ saveCount = 0
  /\ staleRejects = 0
  /\ staleRejected = FALSE
  /\ commitOwner = NONE
  /\ commitLeaseNo = 0
  /\ commitUntil = 0
  /\ commitClock = 0
  /\ runSaveCount = [r \in Runs |-> 0]

Tick ==
  /\ clock < MaxClock
  /\ clock' = clock + 1
  /\ UNCHANGED <<shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchState, batchOwner, batchLeaseNo, batchRun, batchAck,
    localLaunch, saveCount, staleRejects, staleRejected,
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount>>

TakeShard(o) ==
  /\ o \in Owners
  /\ (shardOwner = NONE \/ shardUntil <= clock)
  /\ shardLeaseNo < MaxLeaseNo
  /\ shardOwner' = o
  /\ shardLeaseNo' = shardLeaseNo + 1
  /\ shardUntil' = clock + 1
  /\ UNCHANGED <<clock, runStatus, batchState, batchOwner, batchLeaseNo,
    batchRun, batchAck, localLaunch, saveCount, staleRejects, staleRejected,
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount>>

RenewShard(o) ==
  /\ shardOwner = o
  /\ shardUntil > clock
  /\ shardUntil' = clock + 1
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, runStatus, batchState,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount>>

Prepare(o) ==
  /\ o \in Owners
  /\ shardOwner = o
  /\ shardUntil > clock
  /\ batchState = Idle
  /\ batchOwner' = o
  /\ staleRejected' = FALSE
  /\ batchLeaseNo' = shardLeaseNo
  /\ batchState' = Prepared
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchRun, batchAck, localLaunch, saveCount, staleRejects,
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount>>

ExpireShard ==
  /\ shardOwner # NONE
  /\ shardUntil <= clock
  /\ shardOwner' = NONE
  /\ UNCHANGED <<clock, shardLeaseNo, shardUntil, runStatus, batchState,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount>>

CommitBatch ==
  /\ batchState = Prepared
  /\ batchOwner # NONE
  /\ (shardOwner # batchOwner \/ shardLeaseNo # batchLeaseNo \/ shardUntil <= clock)
  /\ staleRejects' = staleRejects + 1
  /\ staleRejected' = TRUE
  /\ batchState' = Idle
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount>>

CommitFresh ==
  /\ batchState = Prepared
  /\ batchOwner = shardOwner
  /\ batchLeaseNo = shardLeaseNo
  /\ shardUntil > clock
  /\ batchState' = Committed
  /\ saveCount' = saveCount + 1
  /\ runSaveCount' = [r \in Runs |-> saveCount' ]
  /\ commitOwner' = shardOwner
  /\ commitLeaseNo' = shardLeaseNo
  /\ commitUntil' = shardUntil
  /\ commitClock' = clock
  /\ batchAck' = TRUE
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchOwner, batchLeaseNo, batchRun, localLaunch, staleRejects, staleRejected>>

LoseAck ==
  /\ batchState = Committed
  /\ batchAck
  /\ batchAck' = FALSE
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchState, batchOwner, batchLeaseNo, batchRun, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount>>

LaunchLocal ==
  /\ batchState = Committed
  /\ batchOwner = shardOwner
  /\ batchLeaseNo = shardLeaseNo
  /\ shardUntil > clock
  /\ localLaunch' = TRUE
  /\ batchState' = Launched
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchOwner, batchLeaseNo, batchRun, batchAck, saveCount, staleRejects,
    staleRejected, commitOwner, commitLeaseNo, commitUntil, commitClock,
    runSaveCount>>

FinishRuns ==
  /\ batchState = Launched
  /\ localLaunch
  /\ runStatus' = [r \in Runs |-> Finished]
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, batchState,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount>>

RecoverCommitted(o) ==
  /\ batchState = Committed
  /\ shardOwner = o
  /\ shardUntil > clock
  /\ (batchOwner # o \/ batchLeaseNo # shardLeaseNo \/ ~batchAck)
  /\ batchOwner' = o
  /\ batchLeaseNo' = shardLeaseNo
  /\ batchAck' = TRUE
  /\ commitOwner' = o
  /\ commitLeaseNo' = shardLeaseNo
  /\ commitUntil' = shardUntil
  /\ commitClock' = clock
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchState, batchRun, localLaunch, saveCount, staleRejects,
    staleRejected, runSaveCount>>

Next ==
  (Tick)
  \/ (\E o \in Owners : TakeShard(o))
  \/ (\E o \in Owners : RenewShard(o))
  \/ (\E o \in Owners : Prepare(o))
  \/ (ExpireShard)
  \/ (CommitBatch)
  \/ (CommitFresh)
  \/ (LoseAck)
  \/ (LaunchLocal)
  \/ (FinishRuns)
  \/ (\E o \in Owners : RecoverCommitted(o))

TypeOK ==
  /\ clock \in 0..MaxClock
  /\ shardOwner \in Owners \cup {NONE}
  /\ shardLeaseNo \in 0..MaxLeaseNo
  /\ shardUntil \in 0..MaxClock + 1
  /\ runStatus \in [Runs -> {Running, Finished}]
  /\ batchState \in {Idle, Prepared, Committed, Launched}
  /\ batchOwner \in Owners \cup {NONE}
  /\ batchLeaseNo \in 0..MaxLeaseNo
  /\ batchRun \in Runs
  /\ batchAck \in BOOLEAN
  /\ localLaunch \in BOOLEAN
  /\ saveCount \in 0..1
  /\ runSaveCount \in [Runs -> 0..1]
  /\ staleRejects \in 0..MaxLeaseNo
  /\ commitOwner \in Owners \cup {NONE}
  /\ commitLeaseNo \in 0..MaxLeaseNo
  /\ commitUntil \in 0..MaxClock + 1
  /\ commitClock \in 0..MaxClock
  /\ staleRejected \in BOOLEAN

FreshCommitOwnsShard ==
  (batchState = Committed /\ batchAck) =>
    (commitOwner = batchOwner /\ commitLeaseNo = batchLeaseNo
      /\ commitClock < commitUntil)

NoPartialBatch ==
  (batchState = Committed \/ batchState = Launched)
    => (\A r \in Runs : runSaveCount[r] = saveCount)

NoLaunchBeforeCommit ==
  localLaunch => batchState = Launched /\ saveCount = 1

StaleCommitRejected ==
  staleRejected => batchState # Committed

ExpiryRequiresRollover ==
  shardOwner = NONE => shardUntil <= clock

Safety == TypeOK /\ FreshCommitOwnsShard /\ NoPartialBatch /\ NoLaunchBeforeCommit /\ StaleCommitRejected /\ ExpiryRequiresRollover

Spec == Init /\ [][Next]_vars
THEOREM Spec => []Safety
====
