---- MODULE GraphLiveJoin ----
EXTENDS FiniteSets, TLC, Naturals

CONSTANTS Edges, JoinKinds, MaxRejects, MaxGenerations

VARIABLES active, withdrawn, tokens, joinKind, quorum, fired, forced, fireCount,
          generation, fireTotal, fireGenerations, fireActive, fireDelivered,
          fireJoin, fireQuorum, fireForced, added, removed, delivered, rejected

vars == <<active, withdrawn, tokens, joinKind, quorum, fired, forced, fireCount,
          generation, fireTotal, fireGenerations, fireActive, fireDelivered,
          fireJoin, fireQuorum, fireForced, added, removed, delivered, rejected>>

TypeOK ==
    /\ active \subseteq Edges
    /\ withdrawn \subseteq Edges
    /\ active \cap withdrawn = {}
    /\ tokens \subseteq Edges
    /\ joinKind \in JoinKinds
    /\ quorum \in 1..Cardinality(Edges)
    /\ fired \in BOOLEAN
    /\ forced \in BOOLEAN
    /\ fireCount \in 0..1
    /\ generation \in 0..MaxGenerations
    /\ fireTotal \in 0..(MaxGenerations + 1)
    /\ fireGenerations \subseteq 0..MaxGenerations
    /\ fireCount = IF generation \in fireGenerations THEN 1 ELSE 0
    /\ fireActive \subseteq Edges
    /\ fireDelivered \subseteq Edges
    /\ fireJoin \in JoinKinds
    /\ fireQuorum \in 1..Cardinality(Edges)
    /\ fireForced \in BOOLEAN
    /\ added \subseteq Edges
    /\ removed \subseteq Edges
    /\ delivered \subseteq Edges
    /\ rejected \in 0..MaxRejects

Init ==
    /\ active = {"e0", "e1"}
    /\ withdrawn = {}
    /\ tokens = {"e0"}
    /\ joinKind = "all"
    /\ quorum = 2
    /\ fired = FALSE
    /\ forced = FALSE
    /\ fireCount = 0
    /\ generation = 0
    /\ fireTotal = 0
    /\ fireGenerations = {}
    /\ fireActive = {}
    /\ fireDelivered = {}
    /\ fireJoin = "all"
    /\ fireQuorum = 1
    /\ fireForced = FALSE
    /\ added = {}
    /\ removed = {}
    /\ delivered = {"e0"}
    /\ rejected = 0

JoinMet ==
    \/ joinKind = "any" /\ Cardinality(tokens \cap active) >= 1
    \/ joinKind = "all" /\ active # {} /\ active \subseteq tokens
    \/ joinKind = "quorum" /\ Cardinality(tokens \cap active) >= quorum

AddEdge(e) ==
    /\ e \in Edges \ active
    /\ e \notin withdrawn
    /\ active' = active \cup {e}
    /\ added' = added \cup {e}
    /\ UNCHANGED <<withdrawn, tokens, joinKind, quorum, fired, forced,
                    generation, fireTotal, fireGenerations, fireCount,
                    fireActive, fireDelivered, fireJoin, fireQuorum, fireForced,
                    removed, delivered, rejected>>

WithdrawEdge(e) ==
    /\ e \in active
    /\ active' = active \ {e}
    /\ withdrawn' = withdrawn \cup {e}
    /\ removed' = removed \cup {e}
    /\ UNCHANGED <<tokens, joinKind, quorum, fired, forced, generation, fireTotal, fireGenerations,
                    fireCount, fireActive, fireDelivered, fireJoin, fireQuorum, fireForced,
                    added, delivered, rejected>>

Deliver(e) ==
    /\ e \in active
    /\ e \notin tokens
    /\ ~fired
    /\ tokens' = tokens \cup {e}
    /\ delivered' = delivered \cup {e}
    /\ UNCHANGED <<active, withdrawn, joinKind, quorum, fired, forced,
                    generation, fireTotal, fireGenerations, fireCount,
                    fireActive, fireDelivered, fireJoin, fireQuorum, fireForced,
                    added, removed, rejected>>

ForceEntry ==
    /\ ~fired
    /\ ~forced
    /\ forced' = TRUE
    /\ UNCHANGED <<active, withdrawn, tokens, joinKind, quorum, fired,
                    generation, fireTotal, fireGenerations, fireCount,
                    fireActive, fireDelivered, fireJoin, fireQuorum, fireForced,
                    added, removed, delivered, rejected>>

Fire ==
    /\ ~fired
    /\ (forced \/ JoinMet)
    /\ fired' = TRUE
    /\ fireCount' = 1
    /\ generation' = generation
    /\ fireTotal' = fireTotal + 1
    /\ fireGenerations' = fireGenerations \cup {generation}
    /\ fireActive' = active
    /\ fireDelivered' = delivered
    /\ fireJoin' = joinKind
    /\ fireQuorum' = quorum
    /\ fireForced' = forced
    /\ UNCHANGED <<active, withdrawn, tokens, joinKind, quorum, forced,
                    added, removed, delivered, rejected>>

NewGeneration ==
    /\ fired
    /\ generation < MaxGenerations
    /\ generation' = generation + 1
    /\ fired' = FALSE
    /\ forced' = FALSE
    /\ fireCount' = 0
    /\ tokens' = {}
    /\ delivered' = {}
    /\ UNCHANGED <<active, withdrawn, joinKind, quorum, fireTotal, fireGenerations,
                    fireActive, fireDelivered, fireJoin, fireQuorum, fireForced,
                    added, removed, rejected>>

RejectDuplicate(e) ==
    /\ rejected < MaxRejects
    /\ (e \in tokens \/ fired)
    /\ rejected' = rejected + 1
    /\ UNCHANGED <<active, withdrawn, tokens, joinKind, quorum, fired, forced,
                    generation, fireTotal, fireGenerations, fireCount,
                    fireActive, fireDelivered, fireJoin, fireQuorum, fireForced,
                    added, removed, delivered>>

RejectInactive(e) ==
    /\ rejected < MaxRejects
    /\ e \notin active
    /\ rejected' = rejected + 1
    /\ UNCHANGED <<active, withdrawn, tokens, joinKind, quorum, fired, forced,
                    generation, fireTotal, fireGenerations, fireCount,
                    fireActive, fireDelivered, fireJoin, fireQuorum, fireForced,
                    added, removed, delivered>>

SetJoin(k) ==
    /\ k \in JoinKinds
    /\ ~fired
    /\ joinKind' = k
    /\ UNCHANGED <<active, withdrawn, tokens, quorum, fired, forced, generation,
                    fireTotal, fireGenerations, fireCount, fireActive, fireDelivered,
                    fireJoin, fireQuorum, fireForced, added, removed, delivered, rejected>>

SetQuorum(q) ==
    /\ q \in 1..Cardinality(Edges)
    /\ ~fired
    /\ quorum' = q
    /\ UNCHANGED <<active, withdrawn, tokens, joinKind, fired, forced, generation,
                    fireTotal, fireGenerations, fireCount, fireActive, fireDelivered,
                    fireJoin, fireQuorum, fireForced, added, removed, delivered, rejected>>

TerminalStutter ==
    /\ fired
    /\ rejected = MaxRejects
    /\ UNCHANGED vars

Next ==
    \/ \E e \in Edges : AddEdge(e)
    \/ \E e \in Edges : WithdrawEdge(e)
    \/ \E e \in Edges : Deliver(e)
    \/ ForceEntry
    \/ Fire
    \/ NewGeneration
    \/ \E e \in Edges : RejectDuplicate(e)
    \/ \E e \in Edges : RejectInactive(e)
    \/ \E k \in JoinKinds : SetJoin(k)
    \/ \E q \in 1..Cardinality(Edges) : SetQuorum(q)
    \/ TerminalStutter

NoDoubleFire == fireCount <= 1 /\ fired = (fireCount = 1)
NoOldGenerationRefire == Cardinality(fireGenerations) = fireTotal
NewGenerationEvidence == generation <= MaxGenerations
DistinctActiveInputs == Cardinality(tokens \cap active) <= Cardinality(active)
WithdrawnInputsWait == tokens \cap withdrawn = delivered \cap withdrawn
FireEvidence ==
    ~fired \/ fireForced \/
    CASE fireJoin = "any" -> Cardinality(fireDelivered \cap fireActive) >= 1
      [] fireJoin = "all" -> fireActive # {} /\ fireActive \subseteq fireDelivered
      [] OTHER -> Cardinality(fireDelivered \cap fireActive) >= fireQuorum
LivePredecessorsOnly == FireEvidence
ForcedEntrySafe == fired => FireEvidence
MonotonicWithdrawal == withdrawn \subseteq removed

Inv == /\ TypeOK
      /\ NoDoubleFire
      /\ NoOldGenerationRefire
      /\ NewGenerationEvidence
      /\ DistinctActiveInputs
      /\ WithdrawnInputsWait
      /\ LivePredecessorsOnly
      /\ ForcedEntrySafe
      /\ MonotonicWithdrawal

Terminal == fired /\ rejected = MaxRejects
Spec == Init /\ [][Next]_vars
====
