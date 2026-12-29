---- MODULE TurnGrowGeneration ----
EXTENDS FiniteSets, TLC, Naturals

CONSTANTS Nodes, Edges, Gens, JoinKinds, Budgets, MaxSteps, MaxRejects

VARIABLES incoming, tokens, join, quorum, current, fired, fireCount, forced, spent,
          evidence, evidenceIncoming, exhausted, arrivals, rejects, steps, progress,
          fanParents, copyOf, copyGeneration, withdrawnNodes, withdrawnEdges,
          exitEdge, remappedExit, backSeen

vars == <<incoming, tokens, join, quorum, current, fired, fireCount, forced, spent,
           evidence, evidenceIncoming, exhausted, arrivals, rejects, steps, progress,
           fanParents, copyOf, copyGeneration, withdrawnNodes, withdrawnEdges,
           exitEdge, remappedExit, backSeen>>

Gen == Gens
Pair == {<<n, g>> : n \in Nodes, g \in Gen}
LastGen == CHOOSE g \in Gen : \A h \in Gen : h <= g
LiveIncoming(n) == incoming[n] \ withdrawnEdges
LiveNode(n) == n \in Nodes \ withdrawnNodes

TypeOK ==
    /\ incoming \in [Nodes -> SUBSET Edges]
    /\ tokens \in [Nodes -> [Gen -> SUBSET Edges]]
    /\ join \in [Nodes -> JoinKinds]
    /\ quorum \in [Nodes -> 1..Cardinality(Edges)]
    /\ current \in [Nodes -> Gen]
    /\ fired \subseteq Pair
    /\ fireCount \in [Pair -> 0..1]
    /\ forced \subseteq Pair
    /\ spent \in [Nodes -> 0..MaxSteps]
    /\ evidence \in [Pair -> SUBSET Edges]
    /\ evidenceIncoming \in [Pair -> SUBSET Edges]
    /\ exhausted \subseteq Pair
    /\ arrivals \subseteq Nodes \X Gen \X Edges
    /\ rejects \in 0..MaxRejects
    /\ steps \in 0..MaxSteps
    /\ progress \subseteq 0..(MaxSteps - 1)
    /\ fanParents \subseteq Nodes
    /\ copyOf \in [Nodes -> Nodes]
    /\ copyGeneration \in [Nodes -> Gen]
    /\ withdrawnNodes \subseteq Nodes
    /\ withdrawnEdges \subseteq Edges
    /\ exitEdge \in [Nodes -> Edges]
    /\ remappedExit \in [Nodes -> Edges]
    /\ backSeen \subseteq Nodes
    /\ \A n \in Nodes : spent[n] <= Budgets
    /\ \A n \in Nodes : current[n] \in Gen
    /\ \A p \in Pair : evidence[p] \subseteq evidenceIncoming[p]
    /\ \A n \in Nodes : copyOf[n] = n \/ copyOf[n] \in fanParents
    /\ \A n \in Nodes : copyOf[n] = n => copyGeneration[n] = 0

Init ==
    /\ incoming = [n \in Nodes |->
          IF n = "n0" THEN {"e0", "e1"}
          ELSE IF n = "n1" THEN {"e2"} ELSE {}]
    /\ tokens = [n \in Nodes |-> [g \in Gen |->
          IF n = "n0" /\ g = 0 THEN {"e0"}
          ELSE IF n = "n1" /\ g = 0 THEN {"e2"} ELSE {}]]
    /\ join = [n \in Nodes |-> IF n = "n0" THEN "all" ELSE "any"]
    /\ quorum = [n \in Nodes |-> 1]
    /\ current = [n \in Nodes |-> 0]
    /\ fired = {}
    /\ fireCount = [p \in Pair |-> 0]
    /\ forced = {}
    /\ spent = [n \in Nodes |-> 0]
    /\ evidence = [p \in Pair |-> {}]
    /\ evidenceIncoming = [p \in Pair |-> {}]
    /\ exhausted = {}
    /\ arrivals = {<<"n0", 0, "e0">>, <<"n1", 0, "e2">>}
    /\ rejects = 0
    /\ steps = 0
    /\ progress = {}
    /\ fanParents = {"n0"}
    /\ copyOf = [n \in Nodes |-> IF n = "n2" THEN "n0" ELSE IF n = "n3" THEN "n0" ELSE n]
    /\ copyGeneration = [n \in Nodes |-> 0]
    /\ withdrawnNodes = {}
    /\ withdrawnEdges = {}
    /\ exitEdge = [n \in Nodes |-> IF n = "n1" THEN "e2" ELSE IF n = "n2" THEN "e3" ELSE IF n = "n3" THEN "e4" ELSE "e0"]
    /\ remappedExit = [n \in Nodes |-> exitEdge[n]]
    /\ backSeen = {}

JoinMet(n, g) ==
    \/ join[n] = "any" /\ Cardinality(tokens[n][g] \cap LiveIncoming(n)) >= 1
    \/ join[n] = "all" /\ LiveIncoming(n) # {} /\ LiveIncoming(n) \subseteq tokens[n][g]
    \/ join[n] = "quorum" /\ Cardinality(tokens[n][g] \cap LiveIncoming(n)) >= quorum[n]

CanRun(n, g) ==
    /\ LiveNode(n)
    /\ g = current[n]
    /\ <<n, g>> \notin fired
    /\ spent[n] < Budgets
    /\ (<<n, g>> \in forced \/ JoinMet(n, g))

RecordStep(nextProgress) ==
    /\ steps < MaxSteps
    /\ steps' = steps + 1
    /\ progress' = progress \cup {steps}
    /\ nextProgress

Grow(n, e) ==
    /\ LiveNode(n) /\ e \in Edges /\ e \notin LiveIncoming(n)
    /\ RecordStep(
          /\ incoming' = [incoming EXCEPT ![n] = @ \cup {e}]
          /\ UNCHANGED <<tokens, join, quorum, current, fired, fireCount, forced, spent,
                         evidence, evidenceIncoming, exhausted, arrivals, rejects,
                         fanParents, copyOf, copyGeneration, withdrawnNodes,
                         withdrawnEdges, exitEdge, remappedExit, backSeen>>)

Deliver(n, e) ==
    /\ LiveNode(n) /\ e \in LiveIncoming(n)
    /\ e \notin tokens[n][current[n]]
    /\ <<n, current[n], e>> \notin arrivals
    /\ RecordStep(
          /\ tokens' = [tokens EXCEPT ![n][current[n]] = @ \cup {e}]
          /\ arrivals' = arrivals \cup {<<n, current[n], e>>}
          /\ UNCHANGED <<incoming, join, quorum, current, fired, fireCount, forced, spent,
                         evidence, evidenceIncoming, exhausted, rejects,
                         fanParents, copyOf, copyGeneration, withdrawnNodes,
                         withdrawnEdges, exitEdge, remappedExit, backSeen>>)

BackEdge(n) ==
    /\ LiveNode(n) /\ <<n, current[n]>> \in fired
    /\ current[n] < LastGen
    /\ RecordStep(
          /\ current' = [current EXCEPT ![n] = current[n] + 1]
          /\ backSeen' = backSeen \cup {n}
          /\ UNCHANGED <<incoming, tokens, join, quorum, fired, fireCount, forced, spent,
                         evidence, evidenceIncoming, exhausted, arrivals, rejects,
                         fanParents, copyOf, copyGeneration, withdrawnNodes,
                         withdrawnEdges, exitEdge, remappedExit>>)

ForceCopy(n, count) ==
    /\ n \in fanParents
    /\ count \in {0, 2}
    /\ current[n] >= 1
    /\ n \in backSeen
    /\ <<n, current[n]>> \in fired
    /\ <<n, current[n]>> \notin forced
    /\ "n1" \notin withdrawnNodes
    /\ RecordStep(
          /\ forced' = forced \cup {<<n, current[n]>>}
          /\ withdrawnNodes' = withdrawnNodes \cup {"n1"}
          /\ withdrawnEdges' = withdrawnEdges \cup {"e2"}
          /\ incoming' = [incoming EXCEPT
                !["n2"] = IF count = 2 THEN {"e2"} ELSE {},
                !["n3"] = IF count = 2 THEN {"e2"} ELSE {}]
          /\ copyGeneration' = [copyGeneration EXCEPT
                !["n2"] = current[n], !["n3"] = current[n]]
          /\ remappedExit' = [remappedExit EXCEPT
                !["n2"] = "e3", !["n3"] = "e4"]
          /\ UNCHANGED <<tokens, join, quorum, current, fired, fireCount, spent,
                         evidence, evidenceIncoming, exhausted, arrivals, rejects,
                         fanParents, copyOf, exitEdge, backSeen>>)

Fire(n) ==
    /\ CanRun(n, current[n])
    /\ LET p == <<n, current[n]>>
           used == tokens[n][current[n]] \cap LiveIncoming(n)
       IN RecordStep(
          /\ fired' = fired \cup {p}
          /\ fireCount' = [fireCount EXCEPT ![p] = @ + 1]
          /\ spent' = [spent EXCEPT ![n] = @ + 1]
          /\ evidence' = [evidence EXCEPT ![p] = used]
          /\ evidenceIncoming' = [evidenceIncoming EXCEPT ![p] = LiveIncoming(n)]
          /\ UNCHANGED <<incoming, tokens, join, quorum, current, forced, exhausted,
                         arrivals, rejects, fanParents, copyOf, copyGeneration,
                         withdrawnNodes, withdrawnEdges, exitEdge, remappedExit,
                         backSeen>>)

BudgetComplete(n) ==
    /\ LiveNode(n) /\ <<n, current[n]>> \notin fired /\ spent[n] >= Budgets
    /\ RecordStep(
          /\ fired' = fired \cup {<<n, current[n]>>}
          /\ fireCount' = [fireCount EXCEPT ![<<n, current[n]>>] = @ + 1]
          /\ evidence' = [evidence EXCEPT ![<<n, current[n]>>] = {}]
          /\ exhausted' = exhausted \cup {<<n, current[n]>>}
          /\ UNCHANGED <<incoming, tokens, join, quorum, current, forced, spent,
                         evidenceIncoming, arrivals, rejects, fanParents, copyOf,
                         copyGeneration, withdrawnNodes, withdrawnEdges, exitEdge,
                         remappedExit, backSeen>>)

RejectDuplicateOrLate(n, e) ==
    /\ rejects < MaxRejects /\ n \in Nodes /\ e \in Edges
    /\ (e \in tokens[n][current[n]] \/ <<n, current[n]>> \in fired)
    /\ RecordStep(
          /\ rejects' = rejects + 1
          /\ UNCHANGED <<incoming, tokens, join, quorum, current, fired, fireCount, forced,
                         spent, evidence, evidenceIncoming, exhausted, arrivals,
                         fanParents, copyOf, copyGeneration, withdrawnNodes,
                         withdrawnEdges, exitEdge, remappedExit, backSeen>>)

Terminal == steps = MaxSteps \/ (rejects = MaxRejects /\ steps = MaxSteps)
TerminalStutter == Terminal /\ UNCHANGED vars

Next ==
    \/ \E n \in Nodes, e \in Edges : Grow(n, e)
    \/ \E n \in Nodes, e \in Edges : Deliver(n, e)
    \/ \E n \in fanParents, c \in {0, 2} : ForceCopy(n, c)
    \/ \E n \in Nodes : Fire(n)
    \/ \E n \in Nodes : BudgetComplete(n)
    \/ \E n \in Nodes : BackEdge(n)
    \/ \E n \in Nodes, e \in Edges : RejectDuplicateOrLate(n, e)
    \/ TerminalStutter

NormalFireWitness ==
    \E n \in Nodes, g \in Gen :
      /\ g >= 1 /\ <<n, g>> \in fired /\ <<n, g>> \notin exhausted
      /\ evidence[<<n, g>>] # {}
      /\ \E h \in 0..(g - 1) : <<n, h>> \in fired /\ <<n, h>> \notin exhausted
ExhaustionWitness == \E p \in exhausted : p \notin forced
NoNormalLater == ~NormalFireWitness
NoExhaustion == ~ExhaustionWitness

OneFirePerNodeGeneration ==
    /\ fired \subseteq Pair
    /\ \A n \in Nodes, g \in Gen : fireCount[<<n, g>>] <= 1
    /\ \A p \in Pair : (p \in fired) <=> (fireCount[p] = 1)
DistinctIncomingEvidence ==
    /\ \A p \in fired : evidence[p] \subseteq evidenceIncoming[p]
    /\ \A n \in Nodes, g \in Gen : <<n, g>> \in fired /\ <<n, g>> \notin forced =>
       <<n, g>> \in exhausted \/ CASE join[n] = "any" -> Cardinality(evidence[<<n, g>>]) >= 1
       [] join[n] = "all" -> evidenceIncoming[<<n, g>>] # {} /\ evidenceIncoming[<<n, g>>] \subseteq evidence[<<n, g>>]
       [] OTHER -> Cardinality(evidence[<<n, g>>]) >= quorum[n]
GrowthRecomputesJoin == \A p \in fired : evidenceIncoming[p] \subseteq incoming[p[1]]
GenerationPreserved ==
    \A n \in fanParents, c \in Nodes : copyOf[c] = n /\ c # n /\ copyGeneration[c] # 0 => copyGeneration[c] <= current[n]
OriginalWithdrawnOnCopy ==
    \A n \in fanParents : <<n, current[n]>> \in forced => "n1" \in withdrawnNodes /\ "e2" \in withdrawnEdges
DistinctNestedExits ==
    <<"n0", 1>> \in forced => remappedExit["n2"] # remappedExit["n3"]
DuplicateLateBounded == rejects <= MaxRejects
BudgetFinite == \A n \in Nodes : spent[n] <= Budgets
ProgressAfterSteps == steps = Cardinality(progress)
NoImplicitDeadlock == Terminal \/ steps < MaxSteps
Inv == /\ TypeOK /\ OneFirePerNodeGeneration /\ DistinctIncomingEvidence
      /\ GrowthRecomputesJoin /\ GenerationPreserved /\ OriginalWithdrawnOnCopy
      /\ DistinctNestedExits /\ DuplicateLateBounded /\ BudgetFinite
      /\ ProgressAfterSteps /\ NoImplicitDeadlock
Spec == Init /\ [][Next]_vars
====
