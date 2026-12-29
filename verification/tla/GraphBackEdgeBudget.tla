---- MODULE GraphBackEdgeBudget ----
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS Budget, MaxGeneration, MaxAttempts, MaxRecords, Inputs

Nodes == {0, 1}
RecordKinds == {"ordinary", "attempt", "fire", "back", "exhausted"}
Phases == {"at0", "at1", "back_pending", "done"}

VARIABLES input, phase, generation, budgetUsed, attempts, fired, node1Firings, records, exhausted
vars == <<input, phase, generation, budgetUsed, attempts, fired, node1Firings, records, exhausted>>

Init == /\ input \in Inputs
        /\ phase = "at0"
        /\ generation = 0
        /\ budgetUsed = [n \in Nodes |-> 0]
        /\ attempts = 0
        /\ fired = {}
        /\ node1Firings = 0
        /\ records = <<>>
        /\ exhausted = FALSE

AppendRecord(kind) == /\ Len(records) < MaxRecords - 1
                       /\ records' = Append(records, kind)

AppendExhaustionRecord == /\ Len(records) < MaxRecords
                         /\ records' = Append(records, "exhausted")

Ordinary == /\ phase = "at0"
            /\ budgetUsed[0] < Budget
            /\ AppendRecord("ordinary")
            /\ phase' = "at1"
            /\ budgetUsed' = [budgetUsed EXCEPT ![0] = @ + 1]
            /\ UNCHANGED <<input, generation, attempts, fired, node1Firings, exhausted>>

Attempt == /\ phase = "at1"
          /\ input = "bad"
          /\ generation \notin fired
          /\ attempts < MaxAttempts
          /\ AppendRecord("attempt")
          /\ attempts' = attempts + 1
          /\ UNCHANGED <<input, phase, generation, budgetUsed, fired, node1Firings, exhausted>>

FireGood == /\ phase = "at1"
            /\ input = "good"
            /\ generation \notin fired
            /\ budgetUsed[1] < Budget
            /\ AppendRecord("fire")
            /\ phase' = "back_pending"
            /\ budgetUsed' = [budgetUsed EXCEPT ![1] = @ + 1]
            /\ fired' = fired \cup {generation}
            /\ node1Firings' = node1Firings + 1
            /\ attempts' = 0
            /\ UNCHANGED <<input, generation, exhausted>>

FireBad == /\ phase = "at1"
           /\ input = "bad"
           /\ attempts = MaxAttempts
           /\ generation \notin fired
           /\ budgetUsed[1] < Budget
           /\ AppendRecord("fire")
           /\ phase' = "at1"
           /\ budgetUsed' = [budgetUsed EXCEPT ![1] = @ + 1]
           /\ fired' = fired \cup {generation}
           /\ node1Firings' = node1Firings + 1
           /\ attempts' = 0
           /\ UNCHANGED <<input, generation, exhausted>>

Back == /\ phase = "back_pending"
        /\ input = "good"
        /\ generation < MaxGeneration
        /\ AppendRecord("back")
        /\ phase' = "at0"
        /\ generation' = generation + 1
        /\ UNCHANGED <<input, budgetUsed, attempts, fired, node1Firings, exhausted>>

Exhaust == /\ ~exhausted
            /\ ((phase = "at0" /\ budgetUsed[0] = Budget) \/
                (phase = "at1" /\ (budgetUsed[1] = Budget \/ generation \in fired)) \/
                (phase = "back_pending" /\ generation = MaxGeneration))
            /\ AppendExhaustionRecord
            /\ phase' = "done"
            /\ exhausted' = TRUE
            /\ UNCHANGED <<input, generation, budgetUsed, attempts, fired, node1Firings>>

Terminal == /\ phase = "done"
           /\ UNCHANGED vars

Next == Ordinary \/ Attempt \/ FireGood \/ FireBad \/ Back \/ Exhaust \/ Terminal

TypeOK == /\ input \in Inputs
         /\ phase \in Phases
         /\ generation \in 0..MaxGeneration
         /\ budgetUsed \in [Nodes -> 0..Budget]
         /\ attempts \in 0..MaxAttempts
         /\ fired \subseteq 0..MaxGeneration
         /\ node1Firings \in 0..Budget
         /\ records \in Seq(RecordKinds)
         /\ Len(records) <= MaxRecords
         /\ exhausted \in BOOLEAN

BudgetInvariant == /\ budgetUsed[0] <= Budget
                  /\ budgetUsed[1] = node1Firings
                  /\ node1Firings <= Budget
                  /\ attempts <= MaxAttempts

GenerationInvariant == /\ generation <= MaxGeneration
                      /\ fired \subseteq 0..generation

ExhaustionInvariant == exhausted => phase = "done"

ExhaustionProgress == []((phase = "back_pending" /\ generation = MaxGeneration)
                         => <>exhausted)

Spec == Init /\ [][Next]_vars

NextNonTerminal == /\ phase # "done"
                   /\ Next

FairSpec == Spec /\ WF_vars(NextNonTerminal)
                  /\ WF_vars(Exhaust)
====
