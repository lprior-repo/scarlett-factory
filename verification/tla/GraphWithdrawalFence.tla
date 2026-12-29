----------------------------- MODULE GraphWithdrawalFence -----------------------------
EXTENDS Naturals, FiniteSets

CONSTANTS NodeSet

Status == {"absent", "pending", "claimed", "running", "historical", "withdrawn"}

VARIABLES status, allocated, nextId, fired, rejected, stale, withdrawn, delivered
vars == <<status, allocated, nextId, fired, rejected, stale, withdrawn, delivered>>

Init ==
    /\ status = [n \in NodeSet |-> "absent"]
    /\ allocated = {}
    /\ nextId = 0
    /\ fired = {}
    /\ rejected = {}
    /\ stale = {}
    /\ withdrawn = {}
    /\ delivered = {}

Grow(n) ==
    /\ nextId < Cardinality(NodeSet)
    /\ n \in NodeSet
    /\ n \notin allocated
    /\ status[n] = "absent"
    /\ allocated' = allocated \cup {n}
    /\ status' = [status EXCEPT ![n] = "pending"]
    /\ nextId' = nextId + 1
    /\ UNCHANGED <<fired, rejected, stale, withdrawn, delivered>>

Claim(n) ==
    /\ n \in allocated
    /\ status[n] = "pending"
    /\ status' = [status EXCEPT ![n] = "claimed"]
    /\ UNCHANGED <<allocated, nextId, fired, rejected, stale, withdrawn, delivered>>

Deliver(n) ==
    /\ n \in allocated
    /\ status[n] = "claimed"
    /\ status' = [status EXCEPT ![n] = "running"]
    /\ fired' = fired \cup {n}
    /\ delivered' = delivered \cup {n}
    /\ UNCHANGED <<allocated, nextId, rejected, stale, withdrawn>>

Complete(n) ==
    /\ n \in allocated
    /\ status[n] = "running"
    /\ status' = [status EXCEPT ![n] = "historical"]
    /\ UNCHANGED <<allocated, nextId, fired, rejected, stale, withdrawn, delivered>>

Withdraw(n) ==
    /\ n \in allocated
    /\ status[n] \in {"pending", "claimed"}
    /\ status' = [status EXCEPT ![n] = "withdrawn"]
    /\ withdrawn' = withdrawn \cup {n}
    /\ UNCHANGED <<allocated, nextId, fired, rejected, stale, delivered>>

RejectWithdrawal(n) ==
    /\ n \in allocated
    /\ status[n] \in {"running", "historical"}
    /\ n \notin rejected
    /\ rejected' = rejected \cup {n}
    /\ UNCHANGED <<status, allocated, nextId, fired, stale, withdrawn, delivered>>

StaleDelivery(n) ==
    /\ n \in allocated
    /\ status[n] = "withdrawn"
    /\ n \notin stale
    /\ stale' = stale \cup {n}
    /\ UNCHANGED <<status, allocated, nextId, fired, rejected, withdrawn, delivered>>

BadStaleDelivery(n) ==
    /\ n \in allocated
    /\ status[n] = "withdrawn"
    /\ n \in stale
    /\ status' = status
    /\ fired' = fired \cup {n}
    /\ UNCHANGED <<allocated, nextId, rejected, stale, withdrawn, delivered>>

Terminal ==
    /\ nextId = Cardinality(NodeSet)
    /\ \A n \in allocated : status[n] \in {"withdrawn", "historical"}

TerminalStutter ==
    /\ Terminal
    /\ UNCHANGED vars

BaseNext ==
    \/ \E n \in NodeSet : Grow(n)
    \/ \E n \in NodeSet : Claim(n)
    \/ \E n \in NodeSet : Deliver(n)
    \/ \E n \in NodeSet : Complete(n)
    \/ \E n \in NodeSet : Withdraw(n)
    \/ \E n \in NodeSet : RejectWithdrawal(n)
    \/ \E n \in NodeSet : StaleDelivery(n)
    \/ TerminalStutter

Next == BaseNext

BadNext == BaseNext \/ (\E n \in NodeSet : BadStaleDelivery(n))

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ status \in [NodeSet -> Status]
    /\ allocated \subseteq NodeSet
    /\ nextId \in 0..Cardinality(NodeSet)
    /\ fired \subseteq allocated
    /\ rejected \subseteq allocated
    /\ stale \subseteq allocated
    /\ withdrawn \subseteq allocated
    /\ delivered \subseteq allocated
    /\ Cardinality(allocated) = nextId

NoReactivation ==
    /\ withdrawn \subseteq {n \in NodeSet : status[n] = "withdrawn"}
    /\ withdrawn \cap fired = {}
    /\ withdrawn \cap delivered = {}

WithdrawalFence ==
    \A n \in NodeSet : n \in rejected => status[n] \in {"running", "historical"}

StaleDeliveryFence ==
    /\ stale \subseteq withdrawn
    /\ stale \cap fired = {}

NoReuse ==
    \A n \in NodeSet : status[n] = "absent" <=> n \notin allocated

ProgressShape ==
    \A n \in NodeSet : status[n] = "historical" => n \in fired

=============================================================================
