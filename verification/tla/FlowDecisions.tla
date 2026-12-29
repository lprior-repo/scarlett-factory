---- MODULE FlowDecisions ----
EXTENDS Naturals, Sequences, FiniteSets, TLC

Nodes == {"a", "b"}
Generations == 0..1
Phases == {"pending", "admitted", "running", "done"}
HostEvents == {"admit", "acquire", "start", "route", "release", "kill", "finish"}
EventCode == [admit |-> 1, acquire |-> 2, start |-> 3, route |-> 4,
              release |-> 5, kill |-> 6, finish |-> 7]

VARIABLES generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted, held,
          killed, finished, engineFold, hostHistory, log, replayPos, replayFold,
          replayLog, replayEnabled, decision

vars == <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted, held,
           killed, finished, engineFold, hostHistory, log, replayPos, replayFold,
           replayLog, replayEnabled, decision>>

Init ==
    /\ generation = 0
    /\ graph = {"a"}
    /\ graphEver = {"a"}
    /\ live = {"a"}
    /\ phase = [n \in Nodes |-> "pending"]
    /\ tokens = [n \in Nodes |-> 0]
    /\ forced = {"a"}
    /\ fired = {}
    /\ fireHistory = <<>>
    /\ attempts = [n \in Nodes |-> 0]
    /\ admitted = [n \in Nodes |-> FALSE]
    /\ held = [n \in Nodes |-> FALSE]
    /\ killed = FALSE
    /\ finished = FALSE
    /\ engineFold = 0
    /\ hostHistory = <<>>
    /\ log = <<>>
    /\ replayPos = 0
    /\ replayFold = 0
    /\ replayLog = <<>>
    /\ replayEnabled = FALSE
    /\ decision = [state |-> "idle", requestVisible |-> FALSE, commitLost |-> FALSE, replayNeeded |-> FALSE, replayed |-> FALSE, answerDelivered |-> FALSE, inbox |-> "empty", approvalApplied |-> FALSE, answerCount |-> 0, applicationCount |-> 0]

JoinMet(n) == ((n = "a") /\ (n \in forced)) \/ ((n = "b") /\ (tokens[n] >= 1))
DecisionAllowsProgress == decision.state \in {"idle", "applied"}
Eligible(n) == DecisionAllowsProgress /\ (n \in live) /\ (phase[n] = "pending") /\ JoinMet(n) /\ ~killed /\ ~finished
NextFold(s, e) == (s + EventCode[e]) % 8
Record(s, e) == <<e, NextFold(s, e)>>

GrowGraph ==
    /\ DecisionAllowsProgress
    /\ ~finished
    /\ graph = {"a"}
    /\ graph' = {"a", "b"}
    /\ graphEver' = graphEver \cup {"b"}
    /\ live' = {"a", "b"}
    /\ Len(hostHistory) < 24
    /\ UNCHANGED <<generation, phase, tokens, forced, fired, fireHistory, attempts,
                    admitted, held, killed, finished, engineFold, hostHistory, log,
                    replayPos, replayFold, replayLog, replayEnabled, decision>>

WithdrawNode(n) ==
    /\ DecisionAllowsProgress
    /\ n \in live /\ n # "a" /\ ~finished
    /\ Len(hostHistory) < 24
    /\ live' = live \ {n}
    /\ phase' = [phase EXCEPT ![n] = "pending"]
    /\ admitted' = [admitted EXCEPT ![n] = FALSE]
    /\ held' = [held EXCEPT ![n] = FALSE]
    /\ UNCHANGED <<generation, graph, graphEver, tokens, forced, fired, fireHistory, attempts, killed,
                    finished, engineFold, hostHistory, log,                     replayPos, replayFold, replayLog, replayEnabled, decision>>

Admit(n) ==
    /\ Eligible(n)
    /\ n \in graph
    /\ phase' = [phase EXCEPT ![n] = "admitted"]
    /\ admitted' = [admitted EXCEPT ![n] = TRUE]
    /\ engineFold' = NextFold(engineFold, "admit")
    /\ hostHistory' = Append(hostHistory, "admit")
    /\ log' = Append(log, Record(engineFold, "admit"))
    /\ UNCHANGED <<generation, graph, graphEver, live, tokens, forced, fired, fireHistory, attempts, held, killed,
                    finished, replayPos, replayFold, replayLog, replayEnabled, decision>>

Acquire(n) ==
    /\ ~killed /\ ~finished /\ phase[n] = "admitted" /\ admitted[n]
    /\ phase' = [phase EXCEPT ![n] = "running"]
    /\ held' = [held EXCEPT ![n] = TRUE]
    /\ engineFold' = NextFold(engineFold, "acquire")
    /\ hostHistory' = Append(hostHistory, "acquire")
    /\ log' = Append(log, Record(engineFold, "acquire"))
    /\ UNCHANGED <<generation, graph, graphEver, live, tokens, forced, fired, fireHistory, attempts, admitted, killed,
                    finished, replayPos, replayFold, replayLog, replayEnabled, decision>>

Start(n) ==
    /\ ~killed /\ ~finished /\ phase[n] = "running" /\ held[n]
    /\ <<n, generation>> \notin fired /\ attempts[n] < 2
    /\ phase' = [phase EXCEPT ![n] = "done"]
    /\ fired' = fired \cup {<<n, generation>>}
    /\ fireHistory' = Append(fireHistory, <<n, generation>>)
    /\ attempts' = [attempts EXCEPT ![n] = @ + 1]
    /\ engineFold' = NextFold(engineFold, "start")
    /\ hostHistory' = Append(hostHistory, "start")
    /\ log' = Append(log, Record(engineFold, "start"))
    /\ UNCHANGED <<generation, graph, graphEver, live, tokens, forced, admitted, held, killed,
                    finished, replayPos, replayFold, replayLog, replayEnabled, decision>>

Route ==
    /\ DecisionAllowsProgress
    /\ ~killed /\ ~finished /\ "b" \in live /\ phase["a"] = "done" /\ phase["b"] = "pending"
    /\ tokens["b"] = 0
    /\ tokens' = [tokens EXCEPT !["b"] = 1]
    /\ engineFold' = NextFold(engineFold, "route")
    /\ hostHistory' = Append(hostHistory, "route")
    /\ log' = Append(log, Record(engineFold, "route"))
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, forced, fired, fireHistory, attempts, admitted, held, killed, finished, replayPos, replayFold, replayLog, replayEnabled, decision>>

Release(n) ==
    /\ ~finished /\ phase[n] = "done" /\ held[n] /\ admitted[n]
    /\ held' = [held EXCEPT ![n] = FALSE]
    /\ admitted' = [admitted EXCEPT ![n] = FALSE]
    /\ engineFold' = NextFold(engineFold, "release")
    /\ hostHistory' = Append(hostHistory, "release")
    /\ log' = Append(log, Record(engineFold, "release"))
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, killed,
                    finished, replayPos, replayFold, replayLog, replayEnabled, decision>>

Kill ==
    /\ ~killed /\ ~finished
    /\ killed' = TRUE
    /\ phase' = [n \in Nodes |-> "pending"]
    /\ admitted' = [n \in Nodes |-> FALSE]
    /\ held' = [n \in Nodes |-> FALSE]
    /\ engineFold' = NextFold(engineFold, "kill")
    /\ hostHistory' = Append(hostHistory, "kill")
    /\ log' = Append(log, Record(engineFold, "kill"))
    /\ UNCHANGED <<generation, graph, graphEver, live, tokens, forced, fired, fireHistory, attempts, finished,
                    replayPos, replayFold, replayLog, replayEnabled, decision>>

Finish ==
    /\ ~finished /\ (killed \/ \A n \in live : phase[n] = "done")
    /\ ~\E n \in Nodes : phase[n] = "running"
    /\ \A n \in Nodes : ~held[n] /\ ~admitted[n]
    /\ finished' = TRUE
    /\ engineFold' = NextFold(engineFold, "finish")
    /\ hostHistory' = Append(hostHistory, "finish")
    /\ log' = Append(log, Record(engineFold, "finish"))
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted,
                    held, killed, replayPos, replayFold, replayLog, replayEnabled, decision>>

NextGeneration ==
    /\ DecisionAllowsProgress
    /\ ~finished /\ ~killed /\ generation = 0
    /\ \A n \in live : phase[n] = "done" /\ ~held[n] /\ ~admitted[n]
    /\ generation' = 1
    /\ phase' = [n \in Nodes |-> "pending"]
    /\ tokens' = [n \in Nodes |-> 0]
    /\ forced' = {"a"}
    /\ admitted' = [n \in Nodes |-> FALSE]
    /\ held' = [n \in Nodes |-> FALSE]
    /\ UNCHANGED <<fired, fireHistory, attempts, killed, finished, engineFold, hostHistory,
                    graph, graphEver, live, log, replayPos, replayFold, replayLog, replayEnabled, decision>>

ReplayStep ==
    /\ replayEnabled
    /\ finished
    /\ replayPos < Len(log)
    /\ replayLog' = Append(replayLog, Record(replayFold, hostHistory[replayPos + 1]))
    /\ replayFold' = NextFold(replayFold, hostHistory[replayPos + 1])
    /\ replayEnabled' = replayEnabled
    /\ replayPos' = replayPos + 1
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts,
                    admitted, held, killed, finished, engineFold, hostHistory, log, decision>>

EnableReplay ==
    /\ ~replayEnabled /\ finished /\ Len(hostHistory) > 0
    /\ replayEnabled' = TRUE
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory,
                    attempts, admitted, held, killed, finished, engineFold, hostHistory,
                    log, replayPos, replayFold, replayLog, decision>>


BeginApproval ==
    /\ ~finished /\ decision.state = "idle"
    /\ decision' = [decision EXCEPT !.state = "pending", !.requestVisible = TRUE]
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted, held, killed,
                    finished, engineFold, hostHistory, log, replayPos, replayFold, replayLog, replayEnabled>>

AbortApprovalTxn ==
    /\ ~finished /\ decision.state = "pending" /\ decision.requestVisible
    /\ decision' = [decision EXCEPT !.state = "aborted", !.requestVisible = FALSE,
                                      !.commitLost = TRUE, !.replayNeeded = TRUE]
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted, held, killed,
                    finished, engineFold, hostHistory, log, replayPos, replayFold, replayLog, replayEnabled>>

DeliverApproval ==
    /\ ~finished /\ decision.commitLost /\ ~decision.answerDelivered
    /\ decision.state \in {"aborted", "replay_wait"}
    /\ decision' = [decision EXCEPT !.answerDelivered = TRUE, !.inbox = "approved", !.answerCount = @ + 1]
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted, held, killed,
                    finished, engineFold, hostHistory, log, replayPos, replayFold, replayLog, replayEnabled>>

ReplayApproval ==
    /\ ~finished /\ decision.commitLost /\ decision.replayNeeded
    /\ ~decision.requestVisible
    /\ decision' = [decision EXCEPT !.requestVisible = TRUE, !.replayed = TRUE,
                                      !.state = "replay_wait"]
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted, held, killed,
                    finished, engineFold, hostHistory, log, replayPos, replayFold, replayLog, replayEnabled>>

ApplyApproval ==
    /\ ~finished /\ decision.requestVisible /\ decision.inbox = "approved"
    /\ ~decision.approvalApplied
    /\ decision' = [decision EXCEPT !.approvalApplied = TRUE, !.applicationCount = @ + 1,
                                      !.replayNeeded = FALSE, !.state = "applied"]
    /\ UNCHANGED <<generation, graph, graphEver, live, phase, tokens, forced, fired, fireHistory, attempts, admitted, held, killed,
                    finished, engineFold, hostHistory, log, replayPos, replayFold, replayLog, replayEnabled>>

DecisionExactlyOnce ==
    /\ decision.answerCount <= 1
    /\ decision.applicationCount <= 1
    /\ decision.answerDelivered => decision.commitLost /\ decision.answerCount = 1
    /\ decision.approvalApplied => decision.answerDelivered /\ decision.applicationCount = 1

Witness ==
    /\ decision.commitLost
    /\ decision.replayed
    /\ decision.answerDelivered
    /\ decision.approvalApplied
    /\ decision.answerCount = 1
    /\ decision.applicationCount = 1
    /\ decision.state = "applied"

Next ==
    \/ \E n \in Nodes : Admit(n)
    \/ \E n \in Nodes : Acquire(n)
    \/ \E n \in Nodes : Start(n)
    \/ Route
    \/ \E n \in Nodes : Release(n)
    \/ Kill \/ Finish \/ NextGeneration \/ GrowGraph \/ EnableReplay
    \/ \E n \in Nodes : WithdrawNode(n)
    \/ ReplayStep
    \/ BeginApproval \/ AbortApprovalTxn \/ DeliverApproval \/ ReplayApproval \/ ApplyApproval

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ generation \in Generations
    /\ (graph = {"a"} \/ graph = {"a", "b"})
    /\ graphEver \subseteq graph \/ graphEver = {"a", "b"}
    /\ live \subseteq graph /\ "a" \in live
    /\ phase \in [Nodes -> Phases]
    /\ tokens \in [Nodes -> 0..1]
    /\ forced \subseteq Nodes
    /\ fired \subseteq (Nodes \X Generations)
    /\ fireHistory \in Seq(Nodes \X Generations) /\ Len(fireHistory) <= 4
    /\ attempts \in [Nodes -> 0..2]
    /\ admitted \in [Nodes -> BOOLEAN]
    /\ held \in [Nodes -> BOOLEAN]
    /\ killed \in BOOLEAN /\ finished \in BOOLEAN
    /\ engineFold \in 0..7
    /\ hostHistory \in Seq(HostEvents) /\ Len(hostHistory) <= 24
    /\ log \in Seq((HostEvents \X (0..7))) /\ Len(log) <= 24
    /\ replayPos \in 0..Len(hostHistory)
    /\ replayFold \in 0..7
    /\ replayLog \in Seq((HostEvents \X (0..7)))
    /\ replayEnabled \in BOOLEAN
    /\ decision \in [state : {"idle", "pending", "aborted", "replay_wait", "applied"}, requestVisible : BOOLEAN, commitLost : BOOLEAN, replayNeeded : BOOLEAN, replayed : BOOLEAN, answerDelivered : BOOLEAN, approvalApplied : BOOLEAN, inbox : {"empty", "approved"}, answerCount : 0..1, applicationCount : 0..1]

NodeOncePerGeneration ==
    \A n \in Nodes :
        /\ attempts[n] <= 2
        /\ \A g \in Generations : Len(SelectSeq(fireHistory,
            LAMBDA p : (p[1] = n) /\ (p[2] = g))) <= 1

JoinOrForced ==
    \A p \in fired : (p[2] < generation) \/ JoinMet(p[1]) \/ (p[1] \in forced)

BudgetBound == \A n \in Nodes : attempts[n] <= 2

KilledScopeBlocks ==
    killed => /\ \A n \in Nodes : phase[n] # "admitted" /\ ~ENABLED Route

AdmissionAndScope ==
    \A n \in Nodes : phase[n] = "running" => admitted[n] /\ held[n]

FinishedQuiescent ==
    finished => /\ \A n \in Nodes : ~held[n] /\ ~admitted[n]
               /\ ~\E n \in Nodes : phase[n] = "running"
               /\ ~ENABLED Route

ReplaySameLog == replayPos = Len(hostHistory) => replayLog = log
ReplayPrefix == replayPos <= Len(log) /\ replayLog = SubSeq(log, 1, replayPos)
ReplayFoldIndependent == replayPos <= Len(hostHistory) /\ Len(replayLog) = replayPos

GraphGrowthMonotonic ==
    /\ graphEver = {"a"} \/ graphEver = {"a", "b"}
    /\ graphEver \subseteq graph \/ graphEver = {"a", "b"}
GraphNeverShrinks == graphEver \subseteq graph
GraphWithdrawalSafe == live \subseteq graph /\ "a" \in live

SixRequestedInvariants == NodeOncePerGeneration /\ JoinOrForced /\ BudgetBound
    /\ KilledScopeBlocks /\ AdmissionAndScope /\ FinishedQuiescent
====
