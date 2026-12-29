---- MODULE GraphProjectionReplay ----
EXTENDS Naturals, Sequences, FiniteSets, TLC

Nodes == 1..3
Edges == 1..2
Steps == 0..5
Ops == {"add_node", "add_edge", "withdraw_node"}

VARIABLES log, step, projectionValid, nodeCounter, edgeCounter,
          activeNodes, withdrawnNodes, activeEdges, withdrawnEdges,
          incoming, tokenRecords, crashed, recovered, rejectionCount, retryCount,
          retryReady, terminal, mismatch

vars == <<log, step, projectionValid, nodeCounter, edgeCounter,
           activeNodes, withdrawnNodes, activeEdges, withdrawnEdges,
           incoming, tokenRecords, crashed, recovered, rejectionCount, retryCount,
           retryReady, terminal, mismatch>>

EmptyProjection == [nodeCounter |-> 1,
                    edgeCounter |-> 0,
                    activeNodes |-> {1},
                    withdrawnNodes |-> {},
                    activeEdges |-> {},
                    withdrawnEdges |-> {},
                    incoming |-> [n \in Nodes |-> {}],
                    tokenRecords |-> <<>>]

EventFor(s) == CASE s = 1 -> [op |-> "add_node", id |-> 2, src |-> 0, dst |-> 0]
                    [] s = 2 -> [op |-> "add_edge", id |-> 1, src |-> 1, dst |-> 2]
                    [] s = 3 -> [op |-> "withdraw_node", id |-> 2, src |-> 0, dst |-> 0]
                    [] s = 4 -> [op |-> "add_node", id |-> 3, src |-> 0, dst |-> 0]
                    [] s = 5 -> [op |-> "add_edge", id |-> 2, src |-> 1, dst |-> 3]

CanonicalLog == log = [i \in 1..Len(log) |-> EventFor(i)]

ForwardEdge(e) == e.op = "add_edge" /\ e.id = 1
BackEdge(e) == e.op = "add_edge" /\ e.id = 2

EmitRecords(e) ==
    IF ForwardEdge(e)
    THEN <<[kind |-> "emitted", edge |-> e.id, generation |-> 0]>>
    ELSE IF BackEdge(e)
    THEN <<[kind |-> "emitted", edge |-> e.id, generation |-> 1]>>
    ELSE <<>>

TokenReplay0 == <<>>
TokenReplay1 == TokenReplay0 \o EmitRecords(log[1])
TokenReplay2 == TokenReplay1 \o EmitRecords(log[2])
TokenReplay3 == TokenReplay2 \o EmitRecords(log[3])
TokenReplay4 == TokenReplay3 \o EmitRecords(log[4])
TokenReplay5 == TokenReplay4 \o EmitRecords(log[5])

ReplayedTokenRecords == CASE Len(log) = 0 -> TokenReplay0
                              [] Len(log) = 1 -> TokenReplay1
                              [] Len(log) = 2 -> TokenReplay2
                              [] Len(log) = 3 -> TokenReplay3
                              [] Len(log) = 4 -> TokenReplay4
                              [] Len(log) = 5 -> TokenReplay5

ExpectedGrowthWithdrawTokens ==
    <<[kind |-> "emitted", edge |-> 1, generation |-> 0],
      [kind |-> "emitted", edge |-> 2, generation |-> 1]>>

ApplyEvent(p, e) ==
    IF e.op = "add_node"
    THEN [p EXCEPT !.nodeCounter = e.id,
                    !.activeNodes = @ \cup {e.id},
                    !.tokenRecords = @ \o EmitRecords(e)]
    ELSE IF e.op = "add_edge"
    THEN [p EXCEPT !.edgeCounter = e.id,
                    !.activeEdges = @ \cup {e.id},
                    !.incoming[e.dst] = @ \cup {e.id},
                    !.tokenRecords = @ \o EmitRecords(e)]
    ELSE [p EXCEPT !.withdrawnNodes = @ \cup {e.id},
                    !.activeNodes = @ \ {e.id},
                    !.activeEdges = @ \ p.incoming[e.id],
                    !.withdrawnEdges = @ \cup p.incoming[e.id],
                    !.incoming[e.id] = {},
                    !.tokenRecords = @ \o EmitRecords(e)]

Replay0 == EmptyProjection
Replay1 == ApplyEvent(Replay0, log[1])
Replay2 == ApplyEvent(Replay1, log[2])
Replay3 == ApplyEvent(Replay2, log[3])
Replay4 == ApplyEvent(Replay3, log[4])
Replay5 == ApplyEvent(Replay4, log[5])

ReplayedProjection == CASE Len(log) = 0 -> Replay0
                         [] Len(log) = 1 -> Replay1
                         [] Len(log) = 2 -> Replay2
                         [] Len(log) = 3 -> Replay3
                         [] Len(log) = 4 -> Replay4
                         [] Len(log) = 5 -> Replay5

CurrentProjection == [nodeCounter |-> nodeCounter,
                      edgeCounter |-> edgeCounter,
                      activeNodes |-> activeNodes,
                      withdrawnNodes |-> withdrawnNodes,
                      activeEdges |-> activeEdges,
                      withdrawnEdges |-> withdrawnEdges,
                      incoming |-> incoming,
                      tokenRecords |-> tokenRecords]

Init ==
    /\ log = <<>>
    /\ step = 0
    /\ projectionValid = TRUE
    /\ nodeCounter = 1
    /\ edgeCounter = 0
    /\ activeNodes = {1}
    /\ withdrawnNodes = {}
    /\ activeEdges = {}
    /\ withdrawnEdges = {}
    /\ incoming = [n \in Nodes |-> {}]
    /\ tokenRecords = <<>>
    /\ crashed = FALSE
    /\ recovered = FALSE
    /\ rejectionCount = 0
    /\ retryCount = 0
    /\ retryReady = FALSE
    /\ terminal = FALSE
    /\ mismatch = FALSE

RejectBadInput ==
    /\ ~crashed /\ ~terminal /\ step < 5
    /\ ~retryReady /\ rejectionCount < 5
    /\ rejectionCount' = rejectionCount + 1
    /\ retryReady' = TRUE
    /\ UNCHANGED <<log, step, projectionValid, nodeCounter, edgeCounter,
                   activeNodes, withdrawnNodes, activeEdges, withdrawnEdges,
                   incoming, tokenRecords, crashed, recovered, retryCount, terminal, mismatch>>

RetryRejectedInput ==
    /\ ~crashed /\ ~terminal /\ step < 5
    /\ retryReady /\ retryCount < 5
    /\ retryCount' = retryCount + 1
    /\ retryReady' = FALSE
    /\ UNCHANGED <<log, step, projectionValid, nodeCounter, edgeCounter,
                   activeNodes, withdrawnNodes, activeEdges, withdrawnEdges,
                   incoming, tokenRecords, crashed, recovered, rejectionCount, terminal, mismatch>>

PersistCorruptLog ==
    /\ ~crashed /\ ~terminal /\ step < 5 /\ ~retryReady /\ ~mismatch
    /\ \E e \in {[op |-> "add_node", id |-> 2, src |-> 0, dst |-> 0],
                 [op |-> "add_edge", id |-> 1, src |-> 1, dst |-> 2],
                 [op |-> "withdraw_node", id |-> 2, src |-> 0, dst |-> 0],
                 [op |-> "add_node", id |-> 3, src |-> 0, dst |-> 0],
                 [op |-> "add_edge", id |-> 2, src |-> 1, dst |-> 2],
                 [op |-> "add_edge", id |-> 2, src |-> 1, dst |-> 3]} :
       /\ e # EventFor(step + 1)
       /\ log' = Append(log, e)
       /\ step' = step + 1
       /\ nodeCounter' = ApplyEvent(CurrentProjection, e).nodeCounter
       /\ edgeCounter' = ApplyEvent(CurrentProjection, e).edgeCounter
       /\ activeNodes' = ApplyEvent(CurrentProjection, e).activeNodes
       /\ withdrawnNodes' = ApplyEvent(CurrentProjection, e).withdrawnNodes
       /\ activeEdges' = ApplyEvent(CurrentProjection, e).activeEdges
       /\ withdrawnEdges' = ApplyEvent(CurrentProjection, e).withdrawnEdges
       /\        incoming' = ApplyEvent(CurrentProjection, e).incoming
       /\ tokenRecords' = tokenRecords \o EmitRecords(e)
    /\ projectionValid' = FALSE
    /\ recovered' = recovered
    /\ mismatch' = TRUE
    /\ UNCHANGED <<crashed, rejectionCount, retryCount, retryReady, terminal>>

ApplyGoodInput ==
    /\ ~crashed /\ ~terminal /\ step < 5
    /\ ~retryReady
    /\ LET e == EventFor(step + 1) IN
       /\ log' = Append(log, e)
       /\ step' = step + 1
       /\ nodeCounter' = ApplyEvent(CurrentProjection, e).nodeCounter
       /\ edgeCounter' = ApplyEvent(CurrentProjection, e).edgeCounter
       /\ activeNodes' = ApplyEvent(CurrentProjection, e).activeNodes
       /\ withdrawnNodes' = ApplyEvent(CurrentProjection, e).withdrawnNodes
       /\ activeEdges' = ApplyEvent(CurrentProjection, e).activeEdges
       /\ withdrawnEdges' = ApplyEvent(CurrentProjection, e).withdrawnEdges
       /\        incoming' = ApplyEvent(CurrentProjection, e).incoming
       /\ tokenRecords' = tokenRecords \o EmitRecords(e)
    /\ projectionValid' = ~mismatch
    /\ recovered' = recovered
    /\ mismatch' = mismatch
    /\ UNCHANGED <<crashed, rejectionCount, retryCount, retryReady, terminal>>

CrashAtPrefix ==
    /\ ~crashed /\ ~terminal /\ step <= 5
    /\ crashed' = TRUE
    /\ projectionValid' = FALSE
    /\ recovered' = FALSE
    /\ UNCHANGED <<log, step, nodeCounter, edgeCounter, activeNodes,
                   withdrawnNodes,                    activeEdges, withdrawnEdges, incoming, tokenRecords,
                   rejectionCount, retryCount, retryReady, terminal, mismatch>>

Recover ==
    /\ crashed
    /\ crashed' = FALSE
    /\ recovered' = TRUE
    /\ nodeCounter' = ReplayedProjection.nodeCounter
    /\ edgeCounter' = ReplayedProjection.edgeCounter
    /\ activeNodes' = ReplayedProjection.activeNodes
    /\ withdrawnNodes' = ReplayedProjection.withdrawnNodes
    /\ activeEdges' = ReplayedProjection.activeEdges
    /\ withdrawnEdges' = ReplayedProjection.withdrawnEdges
    /\ incoming' = ReplayedProjection.incoming
    /\ tokenRecords' = ReplayedTokenRecords
    /\ projectionValid' = ~mismatch
    /\ UNCHANGED <<log, step, rejectionCount, retryCount, retryReady, terminal, mismatch>>

Finish ==
    /\ ~crashed /\ ~terminal /\ step = 5 /\ ~retryReady
    /\ terminal' = TRUE
    /\ UNCHANGED <<log, step, projectionValid, nodeCounter, edgeCounter,
                   activeNodes, withdrawnNodes, activeEdges, withdrawnEdges,
                   incoming, tokenRecords, crashed, recovered, rejectionCount, retryCount,
                   retryReady, mismatch>>

TerminalStutter ==
    /\ terminal
    /\ UNCHANGED vars

Next ==
    \/ RejectBadInput
    \/ RetryRejectedInput
    \/ PersistCorruptLog
    \/ ApplyGoodInput
    \/ CrashAtPrefix
    \/ Recover
    \/ Finish
    \/ TerminalStutter

Spec == Init /\ [][Next]_vars
LiveSpec == Spec /\ WF_vars(Recover) /\ WF_vars(RetryRejectedInput)

TypeOK ==
    /\ log \in Seq([op : Ops, id : 1..3, src : 0..3, dst : 0..3])
    /\ Len(log) <= 5
    /\ step \in Steps
    /\ projectionValid \in BOOLEAN
    /\ nodeCounter \in 1..3
    /\ edgeCounter \in 0..2
    /\ activeNodes \subseteq Nodes
    /\ withdrawnNodes \subseteq Nodes
    /\ activeEdges \subseteq Edges
    /\ withdrawnEdges \subseteq Edges
    /\ incoming \in [Nodes -> SUBSET Edges]
    /\ tokenRecords \in Seq([kind : {"emitted"}, edge : Edges, generation : 0..1])
    /\ crashed \in BOOLEAN /\ recovered \in BOOLEAN
    /\ rejectionCount \in 0..5
    /\ retryCount \in 0..5
    /\ retryReady \in BOOLEAN /\ terminal \in BOOLEAN
    /\ mismatch \in BOOLEAN

ProjectionMatchesLog ==
    projectionValid => CurrentProjection = ReplayedProjection

TokenRecordsMatchLog ==
    projectionValid => tokenRecords = ReplayedTokenRecords

GrowthWithdrawRecordWitness ==
    (Len(log) = 5 /\ CanonicalLog) => tokenRecords = ExpectedGrowthWithdrawTokens

RecordOrderPreserved ==
    projectionValid => \A i \in 1..Len(tokenRecords) : tokenRecords[i] = ReplayedTokenRecords[i]

CountersMatchSets ==
    mismatch \/
      /\ nodeCounter = Cardinality(activeNodes \cup withdrawnNodes)
      /\ edgeCounter = Cardinality(activeEdges \cup withdrawnEdges)

DisjointGraphSets ==
    mismatch \/
      /\ activeNodes \cap withdrawnNodes = {}
      /\ activeEdges \cap withdrawnEdges = {}

IncomingViewConsistent ==
    mismatch \/
      /\ \A n \in Nodes : incoming[n] \subseteq activeEdges \cup withdrawnEdges
      /\ \A e \in activeEdges : \E n \in Nodes : e \in incoming[n]

RejectedInputsAreRetried ==
    /\ rejectionCount >= retryCount
    /\ retryReady => retryCount < rejectionCount

RetryProgress == []((retryReady) => <>~retryReady)

RecoveryRebuildsDeterministically ==
    /\ crashed => ~projectionValid
    /\ (recovered /\ projectionValid) => ProjectionMatchesLog
    /\ mismatch => ~projectionValid

SuffixAfterRecovery ==
    recovered /\ step > 3 => Len(log) = step

TerminalIsStable == terminal => step = 5 /\ ~crashed

THEOREM Spec => []TypeOK
THEOREM Spec => []ProjectionMatchesLog
THEOREM Spec => []TokenRecordsMatchLog
THEOREM Spec => []RecordOrderPreserved
THEOREM Spec => []GrowthWithdrawRecordWitness
THEOREM Spec => []CountersMatchSets
THEOREM Spec => []DisjointGraphSets
THEOREM Spec => []IncomingViewConsistent
THEOREM Spec => []RejectedInputsAreRetried
THEOREM Spec => []RecoveryRebuildsDeterministically
THEOREM Spec => []SuffixAfterRecovery
THEOREM Spec => []TerminalIsStable
THEOREM Spec => []((mismatch) \/ CanonicalLog)
THEOREM Spec => []RecoveryRebuildsDeterministically
====
