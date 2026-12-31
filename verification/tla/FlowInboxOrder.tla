---- MODULE FlowInboxOrder ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Txns, MaxId

States == {"new", "allocated", "rolledback", "committed"}
NONE == 0
Oldest(S) == CHOOSE x \in S : \A y \in S : x <= y

VARIABLES nextId, inboxId, txState, committed, records, applied,
          ownerTurn, delivered

vars == <<nextId, inboxId, txState, committed, records, applied,
           ownerTurn, delivered>>

Init ==
  /\ Txns # {}
  /\ Cardinality(Txns) = 2
  /\ MaxId >= 3
  /\ nextId = 0
  /\ inboxId = [t \in Txns |-> NONE]
  /\ txState = [t \in Txns |-> "new"]
  /\ committed = {}
  /\ records = {}
  /\ applied = {}
  /\ ownerTurn = NONE
  /\ delivered = FALSE

Allocate(t) ==
  /\ t \in Txns
  /\ txState[t] \in {"new", "rolledback"}
  /\ nextId < MaxId
  /\ nextId' = nextId + 1
  /\ inboxId' = [inboxId EXCEPT ![t] = nextId + 1]
  /\ txState' = [txState EXCEPT ![t] = "allocated"]
  /\ UNCHANGED <<committed, records, applied, ownerTurn, delivered>>

Commit(t) ==
  /\ t \in Txns
  /\ txState[t] = "allocated"
  /\ inboxId[t] \notin committed
  /\ committed' = committed \cup {inboxId[t]}
  /\ records' = records \cup {inboxId[t]}
  /\ txState' = [txState EXCEPT ![t] = "committed"]
  /\ UNCHANGED <<nextId, inboxId, applied, ownerTurn, delivered>>

Rollback(t) ==
  /\ t \in Txns
  /\ txState[t] = "allocated"
  /\ txState' = [txState EXCEPT ![t] = "rolledback"]
  /\ UNCHANGED <<nextId, inboxId, committed, records, applied,
                 ownerTurn, delivered>>

StartTurn ==
  /\ ownerTurn = NONE
  /\ committed \ applied # {}
  /\ ownerTurn' = Oldest(committed \ applied)
  /\ delivered' = FALSE
  /\ UNCHANGED <<nextId, inboxId, txState, committed, records, applied,
                 delivered>>

Deliver ==
  /\ ownerTurn # NONE
  /\ ~delivered
  /\ ownerTurn \in committed
  /\ delivered' = TRUE
  /\ UNCHANGED <<nextId, inboxId, txState, committed, records, applied,
                 ownerTurn>>

CrashRedelivery ==
  /\ ownerTurn # NONE
  /\ delivered
  /\ delivered' = FALSE
  /\ UNCHANGED <<nextId, inboxId, txState, committed, records, applied,
                 ownerTurn>>

RefreshLateTurn ==
  /\ ownerTurn # NONE
  /\ delivered
  /\ committed \ applied # {}
  /\ ownerTurn # Oldest(committed \ applied)
  /\ ownerTurn' = Oldest(committed \ applied)
  /\ delivered' = FALSE
  /\ UNCHANGED <<nextId, inboxId, txState, committed, records, applied>>

Ack(i) ==
  /\ i \in 1..MaxId
  /\ ownerTurn = i
  /\ delivered
  /\ i \in records
  /\ applied' = applied \cup {i}
  /\ ownerTurn' = NONE
  /\ delivered' = FALSE
  /\ UNCHANGED <<nextId, inboxId, txState, committed, records>>

RejectStaleAck(i) ==
  /\ i \in 1..MaxId
  /\ ownerTurn # NONE
  /\ delivered
  /\ i # ownerTurn
  /\ UNCHANGED <<nextId, inboxId, txState, committed, records, applied,
                 ownerTurn, delivered>>

AckTwoBeforeOneWitness ==
  /\ MaxId >= 3
  /\ committed = {1, 2}
  /\ applied = {2}
  /\ ownerTurn = NONE

ReReadOneWitness ==
  /\ MaxId >= 3
  /\ committed = {1, 2}
  /\ applied = {2}
  /\ ownerTurn = 1
  /\ delivered = FALSE

Terminal ==
  /\ committed = applied
  /\ ownerTurn = NONE
  /\ UNCHANGED vars

Next ==
  \/ (\E t \in Txns : Allocate(t))
  \/ (\E t \in Txns : Commit(t))
  \/ (\E t \in Txns : Rollback(t))
  \/ StartTurn
  \/ Deliver
  \/ CrashRedelivery
  \/ RefreshLateTurn
  \/ (\E i \in 1..MaxId : Ack(i))
  \/ (\E i \in 1..MaxId : RejectStaleAck(i))
  \/ Terminal

TypeOK ==
  /\ nextId \in 0..MaxId
  /\ inboxId \in [Txns -> 0..MaxId]
  /\ txState \in [Txns -> States]
  /\ committed \subseteq 1..MaxId
  /\ records \subseteq 1..MaxId
  /\ applied \subseteq 1..MaxId
  /\ ownerTurn \in {NONE} \cup (1..MaxId)
  /\ delivered \in BOOLEAN

CommittedArrivalRetained == committed \subseteq records
NoCommittedArrivalLost == applied \subseteq committed /\ committed \subseteq records
NoAckWithoutRecord == applied \subseteq records
NoDoubleApplication == \A i \in 1..MaxId : i \in applied => i \in committed
AckMatchesTurn == (applied \subseteq committed) /\ (ownerTurn = NONE \/ ownerTurn \in committed)
TurnHasRecord == ownerTurn # NONE => ownerTurn \in records
AppliedMonotone == applied \subseteq committed

Safety == TypeOK /\ CommittedArrivalRetained /\ NoCommittedArrivalLost
  /\ AppliedMonotone
  /\ NoAckWithoutRecord /\ NoDoubleApplication /\ AckMatchesTurn /\ TurnHasRecord

Spec == Init /\ [][Next]_vars
THEOREM Spec => []Safety
====
