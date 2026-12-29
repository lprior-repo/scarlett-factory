---- MODULE FlowMixedVersion ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Owners, Runs, Versions, MaxLeaseNo, MaxClock
NONE == "none"
Idle == "idle"
Prepared == "prepared"
Committed == "committed"
SupportSets == {s \in SUBSET Versions : s # {}}

VARIABLES clock, shardOwner, shardLeaseNo, shardUntil, ownerSupport,
  runLive, runPin, pinHistory, batchState, batchOwner, batchLeaseNo,
  commitOwner, commitLeaseNo, commitClock, saveCount, staleRejected
vars == <<clock, shardOwner, shardLeaseNo, shardUntil, ownerSupport,
  runLive, runPin, pinHistory, batchState, batchOwner, batchLeaseNo,
  commitOwner, commitLeaseNo, commitClock, saveCount, staleRejected>>

Init ==
  /\ clock = 0
  /\ shardOwner = NONE
  /\ shardLeaseNo = 0
  /\ shardUntil = 0
  /\ ownerSupport = [o \in Owners |-> {}]
  /\ runLive = [r \in Runs |-> FALSE]
  /\ runPin = [r \in Runs |-> NONE]
  /\ pinHistory = [r \in Runs |-> NONE]
  /\ batchState = Idle
  /\ batchOwner = NONE
  /\ batchLeaseNo = 0
  /\ commitOwner = NONE
  /\ commitLeaseNo = 0
  /\ commitClock = 0
  /\ saveCount = 0
  /\ staleRejected = FALSE

Tick ==
  /\ clock < MaxClock
  /\ clock' = clock + 1
  /\ UNCHANGED <<shardOwner, shardLeaseNo, shardUntil, ownerSupport,
    runLive, runPin, pinHistory, batchState, batchOwner, batchLeaseNo,
    commitOwner, commitLeaseNo, commitClock, saveCount, staleRejected>>

Admit(r, v) ==
  /\ r \in Runs
  /\ v \in Versions
  /\ ~runLive[r]
  /\ IF shardOwner = NONE THEN TRUE ELSE IF shardUntil <= clock THEN TRUE ELSE v \in ownerSupport[shardOwner]
  /\ runLive' = [runLive EXCEPT ![r] = TRUE]
  /\ runPin' = [runPin EXCEPT ![r] = v]
  /\ pinHistory' = [pinHistory EXCEPT ![r] = v]
  /\ UNCHANGED <<shardOwner, ownerSupport>>
  /\ UNCHANGED <<clock, shardLeaseNo, shardUntil,
    batchState, batchOwner, batchLeaseNo, commitOwner, commitLeaseNo,
    commitClock, saveCount, staleRejected>>

Acquire(o, supported) ==
  /\ o \in Owners
  /\ supported \in SupportSets
  /\ (shardOwner = NONE \/ shardUntil <= clock)
  /\ shardLeaseNo < MaxLeaseNo
  /\ (\A r \in Runs : runLive[r] => runPin[r] \in supported)
  /\ shardOwner' = o
  /\ shardLeaseNo' = shardLeaseNo + 1
  /\ shardUntil' = clock + 1
  /\ ownerSupport' = [ownerSupport EXCEPT ![o] = supported]
  /\ UNCHANGED <<clock, runLive, runPin, pinHistory, batchState,
    batchOwner, batchLeaseNo, commitOwner, commitLeaseNo, commitClock,
    saveCount, staleRejected>>

Renew(o) ==
  /\ shardOwner = o
  /\ shardUntil > clock
  /\ shardUntil' = clock + 1
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, ownerSupport,
    runLive, runPin, pinHistory, batchState, batchOwner, batchLeaseNo,
    commitOwner, commitLeaseNo, commitClock, saveCount, staleRejected>>

Expire ==
  /\ shardOwner # NONE
  /\ shardUntil <= clock
  /\ shardOwner' = NONE
  /\ ownerSupport' = [o \in Owners |-> {}]
  /\ UNCHANGED <<clock, shardLeaseNo, shardUntil, runLive, runPin,
    pinHistory, batchState, batchOwner, batchLeaseNo, commitOwner,
    commitLeaseNo, commitClock, saveCount, staleRejected>>

Prepare(o) ==
  /\ o \in Owners
  /\ shardOwner = o
  /\ shardUntil > clock
  /\ batchState = Idle
  /\ (\A r \in Runs : runLive[r] => runPin[r] \in ownerSupport[o])
  /\ batchState' = Prepared
  /\ batchOwner' = o
  /\ batchLeaseNo' = shardLeaseNo
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, ownerSupport,
    runLive, runPin, pinHistory, commitOwner, commitLeaseNo, commitClock,
    saveCount, staleRejected>>

CommitFresh ==
  /\ batchState = Prepared
  /\ batchOwner = shardOwner
  /\ batchLeaseNo = shardLeaseNo
  /\ shardUntil > clock
  /\ (\A r \in Runs : runLive[r] => runPin[r] \in ownerSupport[shardOwner])
  /\ batchState' = Committed
  /\ commitOwner' = shardOwner
  /\ commitLeaseNo' = shardLeaseNo
  /\ commitClock' = clock
  /\ saveCount' = saveCount + 1
  /\ staleRejected' = FALSE
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, ownerSupport,
    runLive, runPin, pinHistory, batchOwner, batchLeaseNo>>

CommitStale ==
  /\ batchState = Prepared
  /\ (batchOwner # shardOwner \/ batchLeaseNo # shardLeaseNo \/ shardUntil <= clock
    \/ IF shardOwner = NONE THEN TRUE
       ELSE \E r \in Runs : runLive[r] /\ runPin[r] \notin ownerSupport[shardOwner])
  /\ batchState' = Idle
  /\ staleRejected' = TRUE
  /\ UNCHANGED <<clock, shardOwner, shardLeaseNo, shardUntil, ownerSupport,
    runLive, runPin, pinHistory, batchOwner, batchLeaseNo, commitOwner,
    commitLeaseNo, commitClock, saveCount>>

Next == Tick \/ (\E r \in Runs, v \in Versions : Admit(r, v))
  \/ (\E o \in Owners, s \in SupportSets : Acquire(o, s))
  \/ (\E o \in Owners : Renew(o)) \/ Expire
  \/ (\E o \in Owners : Prepare(o)) \/ CommitFresh \/ CommitStale

TypeOK ==
  /\ clock \in 0..MaxClock
  /\ shardOwner \in Owners \cup {NONE}
  /\ shardLeaseNo \in 0..MaxLeaseNo
  /\ shardUntil \in 0..(MaxClock + 1)
  /\ ownerSupport \in [Owners -> SUBSET Versions]
  /\ runLive \in [Runs -> BOOLEAN]
  /\ runPin \in [Runs -> (Versions \cup {NONE})]
  /\ pinHistory \in [Runs -> (Versions \cup {NONE})]
  /\ batchState \in {Idle, Prepared, Committed}
  /\ batchOwner \in Owners \cup {NONE}
  /\ batchLeaseNo \in 0..MaxLeaseNo
  /\ commitOwner \in Owners \cup {NONE}
  /\ commitLeaseNo \in 0..MaxLeaseNo
  /\ commitClock \in 0..MaxClock
  /\ saveCount \in 0..MaxLeaseNo
  /\ staleRejected \in BOOLEAN

LivePinsFixed == \A r \in Runs : runLive[r] => runPin[r] \in Versions
PinHistoryStable == runPin = pinHistory
PinsNeverChange == \A r \in Runs : runLive[r] => runPin[r] = pinHistory[r]
OwnerSupportsLive == IF shardOwner = NONE THEN TRUE ELSE IF shardUntil <= clock THEN TRUE ELSE
  (\A r \in Runs : runLive[r] => runPin[r] \in ownerSupport[shardOwner])
FreshCommitOwnsShard == batchState = Committed =>
  commitOwner = batchOwner /\ commitLeaseNo = batchLeaseNo /\ commitClock < shardUntil
ExpiredOwnerCannotCommit == batchState = Committed => commitClock < shardUntil
StaleCommitRejected == staleRejected => batchState # Committed
LivePinsAdmissible == \A r \in Runs : runLive[r] =>
  IF shardOwner = NONE THEN TRUE ELSE IF shardUntil <= clock THEN TRUE ELSE runPin[r] \in ownerSupport[shardOwner]
Witness30 ==
  \E o \in Owners, r \in Runs, v \in Versions :
    shardOwner = o /\ shardUntil <= clock /\ ~runLive[r] /\ v \notin ownerSupport[o]
Safety == TypeOK /\ LivePinsFixed /\ PinHistoryStable /\ PinsNeverChange
  /\ OwnerSupportsLive /\ LivePinsAdmissible /\ FreshCommitOwnsShard /\ ExpiredOwnerCannotCommit
  /\ StaleCommitRejected
Spec == Init /\ [][Next]_vars
THEOREM Spec => []Safety
====
