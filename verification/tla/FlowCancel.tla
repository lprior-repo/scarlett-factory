---- MODULE FlowCancel ----
EXTENDS Naturals, FiniteSets, TLC

Scopes == {"root", "child"}
Work == {"normal", "cleanup"}
ScopeState == {"active", "canceling", "killed", "released"}
WorkState == {"idle", "admitted", "running", "done", "cancelled", "dropped"}
DecisionState == {"none", "pending", "accepted", "cancelled", "withdrawn"}
SignalState == {"none", "cancel", "kill"}

scopeOf == [w \in Work |-> IF w = "normal" THEN "root" ELSE "child"]
parent == [s \in Scopes |-> IF s = "child" THEN "root" ELSE "root"]

VARIABLES scopeStatus, workStatus, decision, held, killSeen, signal, killIssued
vars == <<scopeStatus, workStatus, decision, held, killSeen, signal, killIssued>>

Init ==
    /\ scopeStatus = [s \in Scopes |-> "active"]
    /\ workStatus = [w \in Work |-> IF w = "normal" THEN "idle" ELSE "idle"]
    /\ decision = [w \in Work |-> IF w = "normal" THEN "pending" ELSE "none"]
    /\ held = [s \in Scopes |-> s = "root"]
    /\ killSeen = [s \in Scopes |-> FALSE]
    /\ signal = [w \in Work |-> "none"]
    /\ killIssued = [s \in Scopes |-> 0]

ScopeLive(s) == scopeStatus[s] \in {"active", "canceling"}
ScopeKilled(s) == scopeStatus[s] = "killed"
ScopeClosed(s) == scopeStatus[s] \in {"killed", "released"}
WorkTerminal(w) == workStatus[w] \in {"done", "cancelled", "dropped"}

AdmitNormal ==
    /\ decision["normal"] = "pending"
    /\ workStatus["normal"] = "idle"
    /\ scopeStatus["root"] = "active"
    /\ ~killSeen["root"]
    /\ workStatus' = [workStatus EXCEPT !["normal"] = "admitted"]
    /\ decision' = [decision EXCEPT !["normal"] = "accepted"]
    /\ UNCHANGED <<scopeStatus, killSeen, held, signal, killIssued>>

AdmitCleanup ==
    /\ decision["cleanup"] = "none"
    /\ workStatus["cleanup"] = "idle"
    /\ scopeStatus["root"] = "canceling"
    /\ ScopeLive("child")
    /\ workStatus' = [workStatus EXCEPT !["cleanup"] = "admitted"]
    /\ decision' = [decision EXCEPT !["cleanup"] = "accepted"]
    /\ held' = [held EXCEPT !["child"] = TRUE]
    /\ UNCHANGED <<scopeStatus, killSeen, signal, killIssued>>

Start(w) ==
    /\ w \in Work
    /\ workStatus[w] = "admitted"
    /\ decision[w] = "accepted"
    /\ ScopeLive(scopeOf[w])
    /\ (w = "normal" => scopeStatus["root"] = "active")
    /\ (w = "cleanup" => scopeStatus["root"] = "canceling")
    /\ workStatus' = [workStatus EXCEPT ![w] = "running"]
    /\ UNCHANGED <<scopeStatus, decision, held, killSeen, signal, killIssued>>

Finish(w) ==
    /\ w \in Work
    /\ workStatus[w] = "running"
    /\ signal[w] # "kill"
    /\ workStatus' = [workStatus EXCEPT ![w] = "done"]
    /\ UNCHANGED <<scopeStatus, decision, held, killSeen, signal, killIssued>>

CancelRoot ==
    /\ scopeStatus["root"] = "active"
    /\ ~killSeen["root"]
    /\ scopeStatus' = [scopeStatus EXCEPT !["root"] = "canceling",
                                      !["child"] = IF scopeStatus["child"] = "active"
                                                     THEN "canceling"
                                                     ELSE @]
    /\ workStatus' = [workStatus EXCEPT
          !["normal"] = IF workStatus["normal"] \in {"idle", "admitted"}
                         THEN "cancelled" ELSE @]
    /\ decision' = [decision EXCEPT
          !["normal"] = IF decision["normal"] = "pending"
                         THEN "cancelled" ELSE @]
    /\ signal' = [w \in Work |-> IF scopeOf[w] = "root" /\ signal[w] = "none"
                                 THEN "cancel" ELSE signal[w]]
    /\ UNCHANGED <<held, killSeen, killIssued>>

CancelChild ==
    /\ scopeStatus["child"] = "active"
    /\ ~killSeen["child"]
    /\ scopeStatus' = [scopeStatus EXCEPT !["child"] = "canceling"]
    /\ workStatus' = [workStatus EXCEPT
          !["cleanup"] = IF workStatus["cleanup"] \in {"idle", "admitted"}
                          THEN "cancelled" ELSE @]
    /\ decision' = [decision EXCEPT
          !["cleanup"] = IF decision["cleanup"] = "pending"
                          THEN "cancelled" ELSE @]
    /\ signal' = [w \in Work |-> IF scopeOf[w] = "child" /\ signal[w] = "none"
                                 THEN "cancel" ELSE signal[w]]
    /\ UNCHANGED <<held, killSeen, killIssued>>

Kill(s) ==
    /\ s \in Scopes
    /\ ScopeLive(s)
    /\ killIssued[s] < 2
    /\ LET affected == {w \in Work : scopeOf[w] = s \/ (s = "root" /\ scopeOf[w] = "child")}
           running == {w \in affected : workStatus[w] = "running"}
           terminal == running = {}
       IN
       /\ scopeStatus' = [scopeStatus EXCEPT ![s] = IF terminal THEN "killed" ELSE "canceling",
                                         !["child"] = IF s = "root" THEN
                                                       IF terminal \/ scopeStatus["child"] = "killed"
                                                       THEN "killed" ELSE "canceling"
                                                       ELSE @]
       /\ workStatus' = [w \in Work |->
             IF w \in affected /\ workStatus[w] = "admitted"
             THEN "dropped" ELSE workStatus[w]]
       /\ decision' = [w \in Work |->
             IF w \in affected /\ decision[w] = "pending" THEN "withdrawn" ELSE decision[w]]
       /\ held' = [held EXCEPT ![s] = IF terminal THEN FALSE ELSE @,
                                 !["child"] = IF s = "root" /\ terminal THEN FALSE ELSE @]
       /\ killSeen' = [killSeen EXCEPT ![s] = terminal,
                                   !["child"] = IF s = "root" /\ terminal THEN TRUE ELSE @]
       /\ signal' = [w \in Work |-> IF w \in affected THEN "kill" ELSE signal[w]]
       /\ killIssued' = [killIssued EXCEPT ![s] = @ + 1]

KillAck(w) ==
    /\ w \in Work
    /\ workStatus[w] = "running"
    /\ signal[w] = "kill"
    /\ LET s == scopeOf[w]
           rootAffected == {x \in Work : scopeOf[x] = "root" \/ scopeOf[x] = "child"}
           remaining == {x \in Work : scopeOf[x] = s /\ x # w /\ workStatus[x] = "running"}
           rootRemaining == {x \in Work : x # w /\ workStatus[x] \in {"admitted", "running"}}
           done == IF s = "root" THEN rootRemaining = {} ELSE remaining = {}
       IN
       /\ workStatus' = [workStatus EXCEPT ![w] = "dropped"]
       /\ scopeStatus' = [scopeStatus EXCEPT ![s] = IF done THEN "killed" ELSE @,
                                         !["child"] = IF s = "root" /\ done THEN "killed" ELSE @]
       /\ held' = [held EXCEPT ![s] = IF done THEN FALSE ELSE @,
                                 !["child"] = IF s = "root" /\ done THEN FALSE ELSE @]
       /\ killSeen' = [killSeen EXCEPT ![s] = done,
                                   !["child"] = IF s = "root" /\ done THEN TRUE ELSE @]
       /\ UNCHANGED <<decision, signal, killIssued>>

Release(s) ==
    /\ s \in Scopes
    /\ ScopeLive(s)
    /\ held[s] \/ ~\E w \in Work : scopeOf[w] = s
    /\ s = "child" \/ scopeStatus["child"] # "canceling" \/
       (\A w \in Work : scopeOf[w] = "child" => workStatus[w] = "idle" \/ WorkTerminal(w))
    /\ \A w \in Work : scopeOf[w] = s =>
          workStatus[w] = "idle" \/ WorkTerminal(w)
    /\ \A w \in Work : scopeOf[w] = s => decision[w] \in {"none", "accepted", "cancelled", "withdrawn"}
    /\ scopeStatus' = [scopeStatus EXCEPT ![s] = "released",
          !["child"] = IF s = "root" /\ scopeStatus["child"] = "canceling"
                         /\ (\A w \in Work : scopeOf[w] = "child" =>
                              workStatus[w] = "idle" \/ WorkTerminal(w))
                         THEN "released" ELSE @]
    /\ held' = [held EXCEPT ![s] = FALSE, !["child"] =
          IF s = "root" /\ scopeStatus["child"] = "canceling"
             /\ (\A w \in Work : scopeOf[w] = "child" =>
                  workStatus[w] = "idle" \/ WorkTerminal(w))
          THEN FALSE ELSE @]
    /\ UNCHANGED <<workStatus, decision, killSeen, signal, killIssued>>

LateAnswer ==
    /\ \E w \in Work : decision[w] \in {"cancelled", "withdrawn"}
    /\ UNCHANGED vars

Next ==
    \/ AdmitNormal
    \/ AdmitCleanup
    \/ \E w \in Work : Start(w)
    \/ \E w \in Work : Finish(w)
    \/ CancelRoot
    \/ CancelChild
    \/ \E s \in Scopes : Kill(s)
    \/ \E w \in Work : KillAck(w)
    \/ \E s \in Scopes : Release(s)
    \/ LateAnswer

TypeOK ==
    /\ scopeStatus \in [Scopes -> ScopeState]
    /\ workStatus \in [Work -> WorkState]
    /\ decision \in [Work -> DecisionState]
    /\ held \in [Scopes -> BOOLEAN]
    /\ killSeen \in [Scopes -> BOOLEAN]
    /\ signal \in [Work -> SignalState]
    /\ killIssued \in [Scopes -> {0, 1, 2}]

CleanupAdmission ==
    scopeStatus["root"] = "canceling" /\ workStatus["cleanup"] = "admitted"
    => decision["cleanup"] = "accepted"

CancelSettlesPending ==
    decision["normal"] = "cancelled" => workStatus["normal"] \in {"cancelled", "dropped"}

KillOutranksCancel ==
    /\ \A s \in Scopes : killSeen[s] => scopeStatus[s] = "killed"
    /\ \A s \in Scopes : scopeStatus[s] = "killed" => killSeen[s]

NoLateWork ==
    /\     \A w \in Work :
        (ScopeKilled(scopeOf[w]) \/ decision[w] \in {"cancelled", "withdrawn"})
        => workStatus[w] \notin {"admitted", "running"}
    /\ \A w \in Work : signal[w] = "kill" /\ workStatus[w] = "running"
       => scopeStatus[scopeOf[w]] = "canceling"
    /\ \A w \in Work : workStatus[w] = "running" => ScopeLive(scopeOf[w])

HeldForStartedWork ==
    \A w \in Work : workStatus[w] \in {"admitted", "running"} => held[scopeOf[w]]

SignalMonotone ==
    /\ \A w \in Work : signal[w] = "kill" =>
          killIssued[scopeOf[w]] > 0 \/ killIssued["root"] > 0
    /\ \A w \in Work : signal[w] = "kill" => signal[w] # "cancel"

KillRequestPreserved ==
    \A s \in Scopes : killIssued[s] > 0 => scopeStatus[s] \in {"canceling", "killed", "released"}

KillSignalWinsRace ==
    \A w \in Work : killSeen[scopeOf[w]] => signal[w] = "kill"

ReleasedQuiescent ==
    \A s \in Scopes : scopeStatus[s] = "released" => ~held[s]

EventuallyReleased ==
    []((scopeStatus["root"] = "canceling" \/ scopeStatus["root"] = "killed")
       => <> (\A s \in Scopes : scopeStatus[s] \in {"killed", "released"}))

Spec == Init /\ [][Next]_vars
        /\ WF_vars(Kill("root"))
        /\ WF_vars(Kill("child"))
        /\ WF_vars(KillAck("normal"))
        /\ WF_vars(KillAck("cleanup"))
        /\ WF_vars(AdmitCleanup)
        /\ WF_vars(Start("normal"))
        /\ WF_vars(Start("cleanup"))
        /\ WF_vars(Finish("normal"))
        /\ WF_vars(Finish("cleanup"))
        /\ WF_vars(Release("root"))
        /\ WF_vars(Release("child"))
====
