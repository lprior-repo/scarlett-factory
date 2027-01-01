---- MODULE FlowStorage ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Owners, Runs, Effects, MaxLeaseNo, MaxClock
NONE == "none"
Running == "running"
Finished == "finished"
Idle == "idle"
Prepared == "prepared"
Committed == "committed"
Launched == "launched"

VARIABLES clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
  batchState, batchOwner, batchLeaseNo, batchRun, batchAck,
  localLaunch, saveCount, staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount,
  effectPhase, pendingEffects, appliedEffects, inboxCount, moneyCount, timerCount, commandCount

vars == <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
  batchState, batchOwner, batchLeaseNo, batchRun, batchAck,
  localLaunch, saveCount, staleRejects, staleRejected, commitOwner,
  commitLeaseNo, commitUntil, commitClock, runSaveCount, effectPhase,
  pendingEffects, appliedEffects, inboxCount, moneyCount, timerCount,
  commandCount>>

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
  /\ effectPhase = "none"
  /\ pendingEffects = {}
  /\ appliedEffects = {}
  /\ inboxCount = 0
  /\ moneyCount = 0
  /\ timerCount = 0
  /\ commandCount = 0

Tick ==
  /\ clock < MaxClock
  /\ clock' = clock + 1
  /\ UNCHANGED <<shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchState, batchOwner, batchLeaseNo, batchRun, batchAck,
    localLaunch, saveCount, staleRejects, staleRejected,
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount,
    effectPhase, pendingEffects, appliedEffects, inboxCount, moneyCount,
    timerCount, commandCount>>

TakeShard(o) ==
  /\ o \in Owners
  /\ (shardOwner = NONE \/ shardUntil <= clock)
  /\ shardLeaseNo < MaxLeaseNo
  /\ shardOwner' = o
  /\ shardLeaseNo' = shardLeaseNo + 1
  /\ shardUntil' = clock + 1
  /\ UNCHANGED <<clock, runStatus, batchState, batchOwner, batchLeaseNo,
    batchRun, batchAck, localLaunch, saveCount, staleRejects, staleRejected,
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount,
    effectPhase, pendingEffects, appliedEffects, inboxCount, moneyCount,
    timerCount, commandCount>>

RenewShard(o) ==
  /\ shardOwner = o
  /\ shardUntil > clock
  /\ shardUntil' = clock + 1
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, runStatus, batchState,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount, effectPhase, pendingEffects, appliedEffects,
    inboxCount, moneyCount, timerCount, commandCount>>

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
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount,
    effectPhase, pendingEffects, appliedEffects, inboxCount, moneyCount,
    timerCount, commandCount>>

ExpireShard ==
  /\ shardOwner # NONE
  /\ shardUntil <= clock
  /\ shardOwner' = NONE
  /\ UNCHANGED <<clock, shardLeaseNo, shardUntil, runStatus, batchState,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount, effectPhase, pendingEffects, appliedEffects,
    inboxCount, moneyCount, timerCount, commandCount>>

CommitBatch ==
  /\ batchState = Prepared
  \* A failed final fence rolls back staged effects as well as an empty batch.
  /\ effectPhase \in {"none", "staged"}
  /\ batchOwner # NONE
  /\ (shardOwner # batchOwner \/ shardLeaseNo # batchLeaseNo \/ shardUntil <= clock)
  /\ staleRejects' = staleRejects + 1
  /\ staleRejected' = TRUE
  /\ batchState' = Idle
  /\ effectPhase' = "none"
  /\ pendingEffects' = {}
  /\ appliedEffects' = {}
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    commitOwner, commitLeaseNo, commitUntil, commitClock, runSaveCount,
    inboxCount, moneyCount, timerCount, commandCount>>

StageEffects ==
  /\ batchState = Prepared
  /\ batchOwner = shardOwner
  /\ batchLeaseNo = shardLeaseNo
  /\ shardUntil > clock
  /\ effectPhase = "none"
  /\ pendingEffects' = Effects
  /\ effectPhase' = "staged"
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchState, batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch,
    saveCount, staleRejects, staleRejected, commitOwner, commitLeaseNo,
    commitUntil, commitClock, runSaveCount, appliedEffects, inboxCount,
    moneyCount, timerCount, commandCount>>

CommitFresh ==
  /\ batchState = Prepared
  /\ effectPhase = "staged"
  /\ pendingEffects = Effects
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
  /\ effectPhase' = "committed"
  /\ appliedEffects' = Effects
  /\ pendingEffects' = {}
  /\ inboxCount' = 1
  /\ moneyCount' = 1
  /\ timerCount' = 1
  /\ commandCount' = 1
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchOwner, batchLeaseNo, batchRun, localLaunch, staleRejects, staleRejected>>

LoseAck ==
  /\ batchState = Committed
  /\ batchAck
  /\ batchAck' = FALSE
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, runStatus,
    batchState, batchOwner, batchLeaseNo, batchRun, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount, effectPhase, pendingEffects, appliedEffects,
    inboxCount, moneyCount, timerCount, commandCount>>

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
    runSaveCount, effectPhase, pendingEffects, appliedEffects, inboxCount,
    moneyCount, timerCount, commandCount>>

FinishRuns ==
  /\ batchState = Launched
  /\ localLaunch
  /\ runStatus' = [r \in Runs |-> Finished]
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, batchState,
    batchOwner, batchLeaseNo, batchRun, batchAck, localLaunch, saveCount,
    staleRejects, staleRejected, commitOwner, commitLeaseNo, commitUntil,
    commitClock, runSaveCount, effectPhase, pendingEffects, appliedEffects,
    inboxCount, moneyCount, timerCount, commandCount>>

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
    staleRejected, runSaveCount, effectPhase, pendingEffects,
    appliedEffects, inboxCount, moneyCount, timerCount, commandCount>>

Next ==
  (Tick)
  \/ (\E o \in Owners : TakeShard(o))
  \/ (\E o \in Owners : RenewShard(o))
  \/ (\E o \in Owners : Prepare(o))
  \/ (ExpireShard)
  \/ (CommitBatch)
  \/ (StageEffects)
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
  /\ effectPhase \in {"none", "staged", "committed"}
  /\ pendingEffects \subseteq Effects
  /\ appliedEffects \subseteq Effects
  /\ inboxCount \in 0..1
  /\ moneyCount \in 0..1
  /\ timerCount \in 0..1
  /\ commandCount \in 0..1

FreshCommitOwnsShard ==
  (batchState = Committed \/ batchState = Launched) =>
    (commitOwner = batchOwner /\ commitLeaseNo = batchLeaseNo
      /\ commitClock < commitUntil)

NoPartialBatch ==
  (batchState = Committed \/ batchState = Launched)
    => (\A r \in Runs : runSaveCount[r] = saveCount)

NoLaunchBeforeCommit ==
  localLaunch => batchState = Launched /\ saveCount = 1

StaleCommitRejected ==
  staleRejected => batchState # Committed

\* Expiry or takeover must not strand a prepared transaction after staging.
StalePreparedCanReject ==
  (batchState = Prepared /\ batchOwner # NONE
    /\ (shardOwner # batchOwner \/ shardLeaseNo # batchLeaseNo \/ shardUntil <= clock))
    => ENABLED CommitBatch

ExpiryRequiresRollover ==
  shardOwner = NONE => shardUntil <= clock

AllEffectsAtomic ==
  /\ effectPhase = "none" => /\ pendingEffects = {} /\ appliedEffects = {}
    /\ inboxCount = 0 /\ moneyCount = 0 /\ timerCount = 0 /\ commandCount = 0
  /\ effectPhase = "staged" => /\ pendingEffects = Effects /\ appliedEffects = {}
    /\ inboxCount = 0 /\ moneyCount = 0 /\ timerCount = 0 /\ commandCount = 0
  /\ effectPhase = "committed" => /\ pendingEffects = {} /\ appliedEffects = Effects
    /\ inboxCount = saveCount /\ moneyCount = saveCount
    /\ timerCount = saveCount /\ commandCount = saveCount
  /\ batchState = Launched => effectPhase = "committed"

FullCommitReached ==
  batchState = Committed /\ saveCount = 1 /\ appliedEffects = Effects

ExpiredCommitRejected ==
  staleRejected /\ staleRejects > 0

Safety == TypeOK /\ FreshCommitOwnsShard /\ NoPartialBatch /\ NoLaunchBeforeCommit
  /\ StaleCommitRejected /\ StalePreparedCanReject
  /\ ExpiryRequiresRollover /\ AllEffectsAtomic

Spec == Init /\ [][Next]_vars
THEOREM Spec => []Safety
====
