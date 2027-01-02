---- MODULE FlowStorageRecovery ----
EXTENDS FlowStorage

StalePrepared ==
  /\ batchState = Prepared
  /\ batchOwner # NONE
  /\ (shardOwner # batchOwner \/ shardLeaseNo # batchLeaseNo \/ shardUntil <= clock)

RejectedWithoutEffects ==
  /\ staleRejected
  /\ batchState = Idle
  /\ effectPhase = "none"
  /\ pendingEffects = {}
  /\ appliedEffects = {}
  /\ saveCount = 0
  /\ inboxCount = 0
  /\ moneyCount = 0
  /\ timerCount = 0
  /\ commandCount = 0

StaleBatchEventuallyRejected ==
  \A rejected \in 0..MaxLeaseNo :
    (StalePrepared /\ staleRejects = rejected)
      ~> (RejectedWithoutEffects /\ staleRejects = rejected + 1)

RecoverySpec == Spec /\ WF_vars(CommitBatch)
====
