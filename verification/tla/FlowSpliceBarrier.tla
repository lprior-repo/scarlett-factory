---- MODULE FlowSpliceBarrier ----
EXTENDS Naturals, FiniteSets

Nodes == 0..4
Mixed == <<"cleanupA", "ordinary">>
AllCleanup == <<"cleanupA", "cleanupB">>
Duplicate == <<"cleanupA", "cleanupA">>
Batches == {Mixed, AllCleanup, Duplicate}
Statuses == {"absent", "pending", "running", "retry", "done", "withdrawn"}

VARIABLES status, nextId, cleanup, scope, offer, outstanding, downstream
vars == <<status, nextId, cleanup, scope, offer, outstanding, downstream>>

Allocated == {n \in Nodes : status[n] # "absent"}
Running == {n \in Nodes : status[n] = "running"}
Settled == {n \in Nodes : status[n] \in {"done", "withdrawn"}}
Producer == IF nextId = 1 THEN 0 ELSE 1

Init ==
    /\ status = [n \in Nodes |-> IF n = 0 THEN "running" ELSE "absent"]
    /\ nextId = 1
    /\ cleanup = {0}
    /\ scope = "active"
    /\ offer = <<>>
    /\ outstanding = 1
    /\ downstream = FALSE

Propose ==
    /\ scope # "killed"
    /\ nextId < 5
    /\ Producer \in Running
    /\ offer' \in Batches
    /\ UNCHANGED <<status, nextId, cleanup, scope, outstanding, downstream>>

Commit ==
    LET fresh == nextId..(nextId + 1)
        retire == IF Producer = 1 /\ status[2] = "pending" THEN {2} ELSE {}
    IN
    /\ status' = [n \in Nodes |-> CASE n = Producer -> "done"
                                    [] n \in retire -> "withdrawn"
                                    [] n \in fresh -> "pending"
                                    [] OTHER -> status[n]]
    /\ cleanup' = cleanup \cup {n \in fresh : offer[n - nextId + 1] # "ordinary"}
    /\ nextId' = nextId + 2
    /\ outstanding' = outstanding + 1 - Cardinality(retire)
    /\ UNCHANGED <<scope, downstream>>

Resolve ==
    /\ offer' = <<>>
    /\ IF offer[1] # offer[2] /\ (scope = "active" \/ "ordinary" \notin {offer[1], offer[2]})
       THEN Commit
       ELSE /\ status' = [status EXCEPT ![Producer] = "retry"]
            /\ UNCHANGED <<nextId, cleanup, scope, outstanding, downstream>>

Start(n) ==
    /\ status[n] \in {"pending", "retry"}
    /\ scope = "active" \/ (scope = "cancelled" /\ n \in cleanup)
    /\ status' = [status EXCEPT ![n] = "running"]
    /\ UNCHANGED <<nextId, cleanup, scope, offer, outstanding, downstream>>

RetrySibling ==
    /\ 2 \in Running
    /\ scope = "active" \/ (scope = "cancelled" /\ 2 \in cleanup)
    /\ status' = [status EXCEPT ![2] = "retry"]
    /\ UNCHANGED <<nextId, cleanup, scope, offer, outstanding, downstream>>

Finish(n) ==
    /\ n \in Running
    /\ status' = [status EXCEPT ![n] = "done"]
    /\ outstanding' = outstanding - 1
    /\ UNCHANGED <<nextId, cleanup, scope, offer, downstream>>

Stop(kind) ==
    /\ scope = "active" \/ (scope = "cancelled" /\ kind = "killed")
    /\ scope' = kind
    /\ LET stopped == {n \in Allocated : status[n] \in {"pending", "retry"}
                                        /\ (kind = "killed" \/ n \notin cleanup)}
       IN /\ status' = [n \in Nodes |-> IF n \notin stopped THEN status[n]
                                        ELSE IF status[n] = "pending" THEN "withdrawn" ELSE "done"]
          /\ outstanding' = outstanding - Cardinality(stopped)
    /\ UNCHANGED <<nextId, cleanup, offer, downstream>>

StartDownstream ==
    /\ scope = "active"
    /\ outstanding = 0
    /\ downstream' = TRUE
    /\ UNCHANGED <<status, nextId, cleanup, scope, offer, outstanding>>

Next ==
    IF offer # <<>> THEN Resolve
    ELSE IF downstream \/ (scope # "active" /\ outstanding = 0) THEN UNCHANGED vars
    ELSE \/ Propose
         \/ \E n \in Nodes : Start(n) \/ Finish(n)
         \/ RetrySibling
         \/ \E kind \in {"cancelled", "killed"} : Stop(kind)
         \/ StartDownstream

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ status \in [Nodes -> Statuses]
    /\ nextId \in {1, 3, 5}
    /\ cleanup \subseteq Allocated
    /\ scope \in {"active", "cancelled", "killed"}
    /\ offer \in Batches \cup {<<>>}
    /\ outstanding \in 0..5
    /\ downstream \in BOOLEAN

WholeBatches ==
    /\ Allocated = 0..(nextId - 1)
    /\ (nextId >= 3 => status[0] = "done")
    /\ (nextId = 5 => status[1] = "done")

BarrierInvariant ==
    /\ outstanding = Cardinality(Allocated \ Settled)
    /\ (downstream => scope = "active" /\ Allocated = Settled)

CleanupOnly ==
    LET waiting == {n \in Nodes : status[n] \in {"pending", "retry"}}
    IN /\ (scope = "cancelled" => waiting \subseteq cleanup)
       /\ (scope = "killed" => waiting = {} /\ offer = <<>>)

ResolutionCheck ==
    IF offer = <<>> THEN UNCHANGED <<nextId, cleanup>>
    ELSE /\ offer' = <<>>
         /\ UNCHANGED <<scope, downstream>>
         /\ IF offer = Duplicate \/ (scope = "cancelled" /\ offer = Mixed)
            THEN /\ UNCHANGED <<nextId, cleanup, outstanding>>
                 /\ status' = [status EXCEPT ![Producer] = "retry"]
            ELSE /\ nextId' = nextId + 2
                 /\ status'[Producer] = "done"
                 /\ status'[nextId] = "pending" /\ status'[nextId + 1] = "pending"
                 /\ cleanup' = cleanup \cup (IF offer = Mixed THEN {nextId} ELSE {nextId, nextId + 1})
                 /\ \A n \in Allocated \ {Producer} :
                       status'[n] = IF status[n] = "pending" THEN "withdrawn" ELSE status[n]

LifetimeCheck ==
    /\ Allocated \subseteq Allocated'
    /\ \A n \in Settled : status'[n] = status[n]
    /\ \A n \in Nodes : status'[n] = "withdrawn" => status[n] \in {"withdrawn", "pending"}
    /\ (scope = "killed" => Running' \subseteq Running /\ UNCHANGED <<nextId, downstream>>)
    /\ (scope = "cancelled" => ((Running' \ Running) \cup (Allocated' \ Allocated)) \subseteq cleanup')

AtomicResolution == [][ResolutionCheck]_vars
LifetimeSafety == [][LifetimeCheck]_vars
====
