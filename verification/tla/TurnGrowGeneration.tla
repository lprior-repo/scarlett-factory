---- MODULE TurnGrowGeneration ----
EXTENDS FiniteSets, TLC, Naturals

CONSTANTS Nodes, Edges, Gens, JoinKinds, Budgets, MaxSteps, MaxRejects

VARIABLES incoming, tokens, join, quorum, current, fired, forced, spent,
          evidence, evidenceIncoming, exhausted, arrivals, rejects, steps, progress

vars == <<incoming, tokens, join, quorum, current, fired, forced, spent,
           evidence, evidenceIncoming, exhausted, arrivals, rejects, steps, progress>>

Gen == Gens
Pair == {<<n, g>> : n \in Nodes, g \in Gen}
LastGen == CHOOSE g \in Gen : \A h \in Gen : h <= g

TypeOK ==
    /\ incoming \in [Nodes -> SUBSET Edges]
    /\ tokens \in [Nodes -> [Gen -> SUBSET Edges]]
    /\ join \in [Nodes -> JoinKinds]
    /\ quorum \in [Nodes -> 1..Cardinality(Edges)]
    /\ current \in [Nodes -> Gen]
    /\ fired \subseteq Pair
    /\ forced \subseteq Pair
    /\ spent \in [Nodes -> 0..MaxSteps]
    /\ evidence \in [Pair -> SUBSET Edges]
    /\ evidenceIncoming \in [Pair -> SUBSET Edges]
    /\ exhausted \subseteq Pair
    /\ arrivals \subseteq Nodes \X Gen \X Edges
    /\ rejects \in 0..MaxRejects
    /\ steps \in 0..MaxSteps
    /\ progress \subseteq 0..(MaxSteps - 1)
    /\ \A n \in Nodes : spent[n] <= Budgets
    /\ \A n \in Nodes : current[n] \in Gen
    /\ \A p \in Pair : evidence[p] \subseteq evidenceIncoming[p]

Init ==
    /\ incoming = [n \in Nodes |-> IF n = "n0" THEN {"e0", "e1"} ELSE {"e2"}]
    /\ tokens = [n \in Nodes |-> [g \in Gen |->
          IF n = "n0" /\ g = 0 THEN {"e0"}
          ELSE IF n = "n1" /\ g = 0 THEN {"e2"} ELSE {}]]
    /\ join = [n \in Nodes |-> IF n = "n0" THEN "all" ELSE "any"]
    /\ quorum = [n \in Nodes |-> 1]
    /\ current = [n \in Nodes |-> 0]
    /\ fired = {}
    /\ forced = {}
    /\ spent = [n \in Nodes |-> 0]
    /\ evidence = [p \in Pair |-> {}]
    /\ evidenceIncoming = [p \in Pair |-> {}]
    /\ exhausted = {}
    /\ arrivals = {<<"n0", 0, "e0">>, <<"n1", 0, "e2">>}
    /\ rejects = 0
    /\ steps = 0
    /\ progress = {}

JoinMet(n, g) ==
    \/ join[n] = "any" /\ Cardinality(tokens[n][g] \cap incoming[n]) >= 1
    \/ join[n] = "all" /\ incoming[n] # {} /\ incoming[n] \subseteq tokens[n][g]
    \/ join[n] = "quorum" /\ Cardinality(tokens[n][g] \cap incoming[n]) >= quorum[n]

CanRun(n, g) ==
    /\ g = current[n]
    /\ <<n, g>> \notin fired
    /\ spent[n] < Budgets
    /\ (forced \cap {<<n, g>>} # {} \/ JoinMet(n, g))

RecordStep(nextProgress) ==
    /\ steps < MaxSteps
    /\ steps' = steps + 1
    /\ progress' = progress \cup {steps}
    /\ nextProgress


Grow(n, e) ==
    /\ n \in Nodes
    /\ e \in Edges
    /\ e \notin incoming[n]
    /\ RecordStep(
          /\ incoming' = [incoming EXCEPT ![n] = @ \cup {e}]
          /\ UNCHANGED <<tokens, join, quorum, current, fired, forced, spent,
                         evidence, evidenceIncoming, exhausted, arrivals, rejects>>)

Deliver(n, e) ==
    /\ n \in Nodes
    /\ e \in incoming[n]
    /\ e \notin tokens[n][current[n]]
    /\ <<n, current[n], e>> \notin arrivals
    /\ RecordStep(
          /\ tokens' = [tokens EXCEPT ![n][current[n]] = @ \cup {e}]
          /\ arrivals' = arrivals \cup {<<n, current[n], e>>}
          /\ UNCHANGED <<incoming, join, quorum, current, fired, forced, spent,
                         evidence, evidenceIncoming, exhausted, rejects>>)

ForceCopy(n) ==
    /\ n \in Nodes
    /\ <<n, current[n]>> \notin fired
    /\ <<n, current[n]>> \notin forced
    /\ RecordStep(
          /\ forced' = forced \cup {<<n, current[n]>>}
          /\ UNCHANGED <<incoming, tokens, join, quorum, current, fired, spent,
                         evidence, evidenceIncoming, exhausted, arrivals, rejects>>)

Fire(n) ==
    /\ CanRun(n, current[n])
    /\ LET p == <<n, current[n]>>
           used == tokens[n][current[n]] \cap incoming[n]
       IN RecordStep(
          /\ fired' = fired \cup {p}
          /\ spent' = [spent EXCEPT ![n] = @ + 1]
          /\ evidence' = [evidence EXCEPT ![p] = used]
          /\ evidenceIncoming' = [evidenceIncoming EXCEPT ![p] = incoming[n]]
          /\ UNCHANGED <<incoming, tokens, join, quorum, current, forced, exhausted,
                         arrivals, rejects>>)

BudgetComplete(n) ==
    /\ n \in Nodes
    /\ <<n, current[n]>> \notin fired
    /\ spent[n] >= Budgets
    /\ RecordStep(
          /\ fired' = fired \cup {<<n, current[n]>>}
          /\ evidence' = [evidence EXCEPT ![<<n, current[n]>>] = {}]
          /\ exhausted' = exhausted \cup {<<n, current[n]>>}
          /\ UNCHANGED <<incoming, tokens, join, quorum, current, forced, spent,
                         evidenceIncoming, arrivals, rejects>>)

Advance(n) ==
    /\ n \in Nodes
    /\ <<n, current[n]>> \in fired
    /\ current[n] < LastGen
    /\ RecordStep(
          /\ current' = [current EXCEPT ![n] = current[n] + 1]
          /\ UNCHANGED <<incoming, tokens, join, quorum, fired, forced, spent,
                         evidence, evidenceIncoming, exhausted, arrivals, rejects>>)

RejectDuplicateOrLate(n, e) ==
    /\ rejects < MaxRejects
    /\ n \in Nodes
    /\ e \in Edges
    /\ (e \in tokens[n][current[n]] \/ <<n, current[n]>> \in fired)
    /\ RecordStep(
          /\ rejects' = rejects + 1
          /\ UNCHANGED <<incoming, tokens, join, quorum, current, fired, forced,
                         spent, evidence, evidenceIncoming, exhausted, arrivals>>)

Terminal ==
    /\ steps = MaxSteps
    \/ (rejects = MaxRejects /\ \A n \in Nodes : current[n] = LastGen)

TerminalStutter ==
    /\ Terminal
    /\ UNCHANGED vars

Next ==
    \/ \E n \in Nodes, e \in Edges : Grow(n, e)
    \/ \E n \in Nodes, e \in Edges : Deliver(n, e)
    \/ \E n \in Nodes : ForceCopy(n)
    \/ \E n \in Nodes : Fire(n)
    \/ \E n \in Nodes : BudgetComplete(n)
    \/ \E n \in Nodes : Advance(n)
    \/ \E n \in Nodes, e \in Edges : RejectDuplicateOrLate(n, e)
    \/ TerminalStutter

NormalFireWitness ==
    \E n \in Nodes, g \in Gen :
      /\ g >= 1
      /\ <<n, g>> \in fired
      /\ <<n, g>> \notin exhausted
      /\ evidence[<<n, g>>] # {}
      /\ \E h \in 0..(g - 1) : <<n, h>> \in fired /\ <<n, h>> \notin exhausted
ExhaustionWitness == \E p \in exhausted : p \notin forced
NoNormalLater == ~NormalFireWitness
NoExhaustion == ~ExhaustionWitness

OneFirePerNodeGeneration ==
    /\ fired \subseteq Pair
    /\ \A n \in Nodes, g \in Gen : Cardinality({p \in fired : p = <<n, g>>}) <= 1

DistinctIncomingEvidence ==
    /\ \A p \in fired : evidence[p] \subseteq evidenceIncoming[p]
    /\ \A n \in Nodes, g \in Gen :
          <<n, g>> \in fired /\ <<n, g>> \notin forced =>
          <<n, g>> \in exhausted \/
          CASE join[n] = "any" -> Cardinality(evidence[<<n, g>>]) >= 1
            [] join[n] = "all" -> evidenceIncoming[<<n, g>>] # {} /\
                                  evidenceIncoming[<<n, g>>] \subseteq evidence[<<n, g>>]
            [] OTHER -> Cardinality(evidence[<<n, g>>]) >= quorum[n]

GrowthRecomputesJoin ==
    /\ \A n \in Nodes, g \in Gen :
      <<n, g>> \in fired => evidenceIncoming[<<n, g>>] \subseteq incoming[n]

DuplicateLateBounded == rejects <= MaxRejects

BudgetFinite == \A n \in Nodes : spent[n] <= Budgets

ProgressAfterSteps == steps = Cardinality(progress)

ProgressAction ==
    \/ \E n \in Nodes, e \in Edges : Grow(n, e)
    \/ \E n \in Nodes, e \in Edges : Deliver(n, e)
    \/ \E n \in Nodes : ForceCopy(n)
    \/ \E n \in Nodes : Fire(n)
    \/ \E n \in Nodes : BudgetComplete(n)
    \/ \E n \in Nodes : Advance(n)
    \/ \E n \in Nodes, e \in Edges : RejectDuplicateOrLate(n, e)

NoImplicitDeadlock == Terminal \/ ENABLED ProgressAction

Inv == /\ TypeOK
      /\ OneFirePerNodeGeneration
      /\ DistinctIncomingEvidence
      /\ GrowthRecomputesJoin
      /\ DuplicateLateBounded
      /\ BudgetFinite
      /\ ProgressAfterSteps
      /\ NoImplicitDeadlock

Spec == Init /\ [][Next]_vars

====
