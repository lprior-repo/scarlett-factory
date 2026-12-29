---- MODULE GraphGrowthAtomicity ----
EXTENDS Naturals, FiniteSets

VARIABLES nodes, edges, scopes, entries, programs, withdrawnNodes, withdrawnEdges,
    nextNode, nextEdge, nextScope, round, phase, lastResult,
    beforeNodes, beforeEdges, beforeScopes, beforeEntries, beforePrograms, beforeWithdrawnNodes,
    beforeWithdrawnEdges, beforeNextNode, beforeNextEdge,
    beforeNextScope, badAttempts, goodAccepts

vars == <<nodes, edges, scopes, entries, programs, withdrawnNodes, withdrawnEdges,
    nextNode, nextEdge, nextScope, round, phase, lastResult,
    beforeNodes, beforeEdges, beforeScopes, beforeEntries, beforePrograms, beforeWithdrawnNodes,
    beforeWithdrawnEdges, beforeNextNode, beforeNextEdge,
    beforeNextScope, badAttempts, goodAccepts>>

Source == IF round = 0 THEN 0 ELSE nextNode - 1
WithdrawTarget == IF round = 0 THEN 0 ELSE 1
CandidateNodes == {nextNode, nextNode + 1}
CandidateScopes == {nextScope}
CandidateEntries == (entries \ {WithdrawTarget}) \cup CandidateNodes
CandidatePrograms ==
    {p \in programs : p.node # WithdrawTarget}
    \cup {
        [node |-> nextNode, program |-> round + 1],
        [node |-> nextNode + 1, program |-> round + 2]
    }
CandidateBadEntries == (entries \ {WithdrawTarget}) \cup {99}
CandidateBadPrograms == CandidatePrograms \cup {
    [node |-> 99, program |-> round + 3]
}
CandidateGoodEdges == {
    [id |-> nextEdge, from |-> nextNode, to |-> nextNode + 1],
    [id |-> nextEdge + 1, from |-> nextNode + 1, to |-> nextNode]
}
CandidateBadEdges == {
    [id |-> nextEdge, from |-> Source, to |-> nextNode],
    [id |-> nextEdge + 1, from |-> nextNode, to |-> 99]
}
CandidateBadWithdrawNodes == {WithdrawTarget, 99}
CandidateBadWithdrawEdges == {nextEdge + 2, 99}

BadPiece ==
    ~(99 \in nodes \cup CandidateNodes)
    /\ ~({e.to : e \in CandidateBadEdges} \subseteq nodes \cup CandidateNodes)
    /\ ~(CandidateBadWithdrawNodes \subseteq nodes)
    /\ ~(CandidateBadWithdrawEdges \subseteq {e.id : e \in edges})

ValidPiece(ns, es, ss) ==
    ns = CandidateNodes
    /\ ss = CandidateScopes
    /\ Cardinality(es) = 2
    /\ {e.from : e \in es} \subseteq nodes \cup ns
    /\ {e.to : e \in es} \subseteq nodes \cup ns
    /\ {e.id : e \in es} = {nextEdge, nextEdge + 1}

ValidProjection ==
    CandidateEntries \subseteq nodes \cup CandidateNodes
    /\ {p.node : p \in CandidatePrograms} = CandidateNodes
    /\ {p.node : p \in CandidatePrograms} \subseteq CandidateEntries

TypeOK ==
    nodes \subseteq Nat
    /\ edges \subseteq [id: Nat, from: Nat, to: Nat]
    /\ scopes \subseteq Nat
    /\ entries \subseteq Nat
    /\ programs \subseteq [node: Nat, program: Nat]
    /\ withdrawnNodes \subseteq Nat
    /\ withdrawnEdges \subseteq Nat
    /\ nextNode \in Nat
    /\ nextEdge \in Nat
    /\ nextScope \in Nat
    /\ round \in Nat
    /\ phase \in {"ready", "rejected", "terminal"}
    /\ lastResult \in {"none", "accepted", "rejected"}
    /\ beforeNodes \subseteq Nat
    /\ beforeEdges \subseteq edges
    /\ beforeScopes \subseteq Nat
    /\ beforeWithdrawnNodes \subseteq Nat
    /\ beforeWithdrawnEdges \subseteq Nat
    /\ beforeNextNode \in Nat
    /\ beforeNextEdge \in Nat
    /\ beforeNextScope \in Nat
    /\ badAttempts \in Nat
    /\ goodAccepts \in Nat

ActiveNodes == nodes \ withdrawnNodes
ActiveEdges == edges \ {e \in edges : e.id \in withdrawnEdges}

MonotoneCounters ==
    nextNode = 1 + 2 * round
    /\ nextEdge = 2 * round
    /\ nextScope = 1 + round

AtomicReject ==
    lastResult = "rejected" =>
        nodes = beforeNodes
        /\ edges = beforeEdges
        /\ scopes = beforeScopes
        /\ entries = beforeEntries
        /\ programs = beforePrograms
        /\ withdrawnNodes = beforeWithdrawnNodes
        /\ withdrawnEdges = beforeWithdrawnEdges
        /\ nextNode = beforeNextNode
        /\ nextEdge = beforeNextEdge
        /\ nextScope = beforeNextScope

GraphGrowthShape ==
    Cardinality(nodes) = 1 + 2 * round
    /\ entries \subseteq nodes
    /\ {p.node : p \in programs} = entries
    /\ Cardinality(edges) = 2 * round
    /\ Cardinality(scopes) = 1 + round
    /\ withdrawnNodes \subseteq nodes
    /\ withdrawnEdges \subseteq {e.id : e \in edges}

RejectedInvalid ==
    lastResult = "rejected" =>
        ~ValidPiece(CandidateNodes, CandidateBadEdges, CandidateScopes)
        \/ ~(CandidateBadEntries \subseteq nodes \cup CandidateNodes)
        \/ ~(CandidateBadPrograms = CandidatePrograms)

ProjectionAtomic ==
    {p.node : p \in programs} = entries
    /\ entries \subseteq ActiveNodes

ActiveView ==
    ActiveNodes \subseteq nodes
    /\ entries \subseteq ActiveNodes
    /\ {e.id : e \in ActiveEdges} \subseteq {e.id : e \in edges}
    /\ withdrawnNodes \cap ActiveNodes = {}
    /\ withdrawnEdges \cap {e.id : e \in ActiveEdges} = {}
    /\ {e.from : e \in ActiveEdges} \subseteq ActiveNodes
    /\ {e.to : e \in ActiveEdges} \subseteq ActiveNodes

Init ==
    nodes = {0}
    /\ edges = {}
    /\ scopes = {0}
    /\ entries = {0}
    /\ programs = {[node |-> 0, program |-> 0]}
    /\ withdrawnNodes = {}
    /\ withdrawnEdges = {}
    /\ nextNode = 1
    /\ nextEdge = 0
    /\ nextScope = 1
    /\ round = 0
    /\ phase = "ready"
    /\ lastResult = "none"
    /\ beforeNodes = {0}
    /\ beforeEdges = {}
    /\ beforeScopes = {0}
    /\ beforeEntries = {0}
    /\ beforePrograms = {[node |-> 0, program |-> 0]}
    /\ beforeWithdrawnNodes = {}
    /\ beforeWithdrawnEdges = {}
    /\ beforeNextNode = 1
    /\ beforeNextEdge = 0
    /\ beforeNextScope = 1
    /\ badAttempts = 0
    /\ goodAccepts = 0

GrowGood ==
    phase \in {"ready", "rejected"}
    /\ round < 2
    /\ ValidPiece(CandidateNodes, CandidateGoodEdges, CandidateScopes)
    /\ nodes' = nodes \cup CandidateNodes
    /\ edges' = edges \cup CandidateGoodEdges
    /\ scopes' = scopes \cup CandidateScopes
    /\ entries' = CandidateEntries
    /\ programs' = CandidatePrograms
    /\ withdrawnNodes' = withdrawnNodes \cup {WithdrawTarget}
    /\ withdrawnEdges' = withdrawnEdges \cup {
        e.id : e \in {x \in edges : x.from = WithdrawTarget \/ x.to = WithdrawTarget}}
    /\ nextNode' = nextNode + 2
    /\ nextEdge' = nextEdge + 2
    /\ nextScope' = nextScope + 1
    /\ round' = round + 1
    /\ phase' = (IF round + 1 = 2 THEN "terminal" ELSE "ready")
    /\ lastResult' = "accepted"
    /\ beforeNodes' = nodes
    /\ beforeEdges' = edges
    /\ beforeScopes' = scopes
    /\ beforeEntries' = entries
    /\ beforePrograms' = programs
    /\ beforeWithdrawnNodes' = withdrawnNodes
    /\ beforeWithdrawnEdges' = withdrawnEdges
    /\ beforeNextNode' = nextNode
    /\ beforeNextEdge' = nextEdge
    /\ beforeNextScope' = nextScope
    /\ badAttempts' = badAttempts
    /\ goodAccepts' = goodAccepts + 1

RejectBad ==
    phase = "ready"
    /\ round < 2
    /\ BadPiece
    /\ nodes' = nodes
    /\ edges' = edges
    /\ scopes' = scopes
    /\ entries' = entries
    /\ programs' = programs
    /\ withdrawnNodes' = withdrawnNodes
    /\ withdrawnEdges' = withdrawnEdges
    /\ nextNode' = nextNode
    /\ nextEdge' = nextEdge
    /\ nextScope' = nextScope
    /\ round' = round
    /\ phase' = "rejected"
    /\ lastResult' = "rejected"
    /\ beforeNodes' = nodes
    /\ beforeEdges' = edges
    /\ beforeScopes' = scopes
    /\ beforeEntries' = entries
    /\ beforePrograms' = programs
    /\ beforeWithdrawnNodes' = withdrawnNodes
    /\ beforeWithdrawnEdges' = withdrawnEdges
    /\ beforeNextNode' = nextNode
    /\ beforeNextEdge' = nextEdge
    /\ beforeNextScope' = nextScope
    /\ badAttempts' = badAttempts + 1
    /\ goodAccepts' = goodAccepts

TerminalStutter ==
    phase = "terminal"
    /\ UNCHANGED vars

Next == GrowGood \/ RejectBad \/ TerminalStutter
Spec == Init /\ [][Next]_vars

====
