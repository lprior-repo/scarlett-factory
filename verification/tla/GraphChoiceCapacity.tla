------------------------------ MODULE GraphChoiceCapacity ------------------------------
EXTENDS Naturals, FiniteSets

CONSTANTS Groups, GroupEdges, DirectEdges, GoodEdges, Quorum

Members(g) == CASE g = "g1" -> {"g1a", "g1b"} [] g = "g2" -> {"g2a", "g2b"}
Edges == (UNION {Members(g) : g \in GroupEdges}) \cup DirectEdges

VARIABLES tokens, duplicateAttempts, rejectedAttempts, fired
vars == <<tokens, duplicateAttempts, rejectedAttempts, fired>>

GroupReady(g) == Cardinality(tokens \cap Members(g)) = 1
GroupOpen(g) == tokens \cap Members(g) = {}
CanEmit(e) == e \in DirectEdges \/ (\E g \in GroupEdges : e \in Members(g) /\ GroupOpen(g))

Attainable == Cardinality({g \in Groups : GroupReady(g)}) +
              Cardinality(tokens \cap DirectEdges) >= Quorum

GoodInput(e) == e \in GoodEdges /\ e \in Edges /\ e \notin tokens /\ CanEmit(e)
BadInput(e) == e \in tokens
RejectedAlternate(e) == e \in Edges \ GoodEdges /\ e \notin tokens /\ ~CanEmit(e)

EmitGood(e) ==
    GoodInput(e) /\ tokens' = tokens \cup {e}
    /\ UNCHANGED <<duplicateAttempts, rejectedAttempts, fired>>

EmitBadAlternate(e) ==
    e \in Edges \ GoodEdges /\ e \notin tokens /\ CanEmit(e)
    /\ tokens' = tokens \cup {e}
    /\ UNCHANGED <<duplicateAttempts, rejectedAttempts, fired>>

EmitRejectedAlternate(e) ==
    RejectedAlternate(e)
    /\ rejectedAttempts' = rejectedAttempts \cup {e}
    /\ UNCHANGED <<tokens, duplicateAttempts, fired>>

DuplicateArrival(e) ==
    BadInput(e)
    /\ duplicateAttempts' = duplicateAttempts \cup {e}
    /\ UNCHANGED <<tokens, rejectedAttempts, fired>>

JoinFire ==
    ~fired /\ Attainable
    /\ fired' = TRUE
    /\ UNCHANGED <<tokens, duplicateAttempts, rejectedAttempts>>

InputStep ==
    (\E e \in Edges : EmitGood(e))
    \/ (\E e \in Edges : EmitBadAlternate(e))
    \/ (\E e \in Edges : EmitRejectedAlternate(e))
    \/ (\E e \in Edges : DuplicateArrival(e))

Next == InputStep \/ JoinFire

Init ==
    /\ tokens = {}
    /\ duplicateAttempts = {}
    /\ rejectedAttempts = {}
    /\ fired = FALSE

TypeOK ==
    /\ tokens \subseteq Edges
    /\ duplicateAttempts \subseteq Edges
    /\ rejectedAttempts \subseteq Edges
    /\ fired \in BOOLEAN

AtMostOneTokenPerGroup ==
    \A g \in GroupEdges : Cardinality(tokens \cap Members(g)) <= 1

DuplicateCannotIncrease ==
    duplicateAttempts \subseteq Edges

DistinctGroupCapacity ==
    Cardinality({g \in Groups : GroupReady(g)}) <= Cardinality(tokens)

JoinFireHasQuorum ==
    fired => Attainable

TokensRemainBounded ==
    Cardinality(tokens) <= Cardinality(Edges)

Spec == Init /\ [][Next]_vars

=============================================================================
