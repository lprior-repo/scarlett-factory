---- MODULE TurnKillBoundary ----
EXTENDS Naturals, FiniteSets, TLC

Scopes == {"root", "branch", "nested", "sibling"}
Descendants == {"branch", "nested"}
Work == {"branchStep", "nestedStep", "cleanup", "siblingStep"}
WorkState == {"idle", "admitted", "running", "done", "cancelled", "dropped"}
ScopeState == {"dormant", "active", "canceling", "killed", "released"}
DecisionState == {"none", "pending", "accepted", "withdrawn", "late"}
RouteState == {"none", "routed", "blocked"}

scopeOf == [w \in Work |->
    CASE w = "branchStep" -> "branch"
      [] w = "nestedStep" -> "nested"
      [] w = "cleanup" -> "branch"
      [] OTHER -> "sibling"]
parent == [s \in Scopes |->
    CASE s = "nested" -> "branch"
      [] s = "branch" -> "root"
      [] s = "sibling" -> "root"
      [] OTHER -> "root"]

VARIABLES scopeState, workState, decision, routeState, routeGate,
          branchGrown, nestedGrown, branchCanceled, cleanupStarted,
          forcedKill, lateSeen, siblingFinished, siblingRouted,
          startCount, descendantStartCount, routeCount, descendantRouteCount,
          killStartCount, killDescendantStartCount,
          killRouteCount, killDescendantRouteCount
vars == <<scopeState, workState, decision, routeState, routeGate,
           branchGrown, nestedGrown, branchCanceled, cleanupStarted,
           forcedKill, lateSeen, siblingFinished, siblingRouted,
           startCount, descendantStartCount, routeCount, descendantRouteCount,
           killStartCount, killDescendantStartCount,
           killRouteCount, killDescendantRouteCount>>

Init ==
    /\ scopeState = [s \in Scopes |-> IF s = "root" THEN "active" ELSE
                       IF s = "sibling" THEN "active" ELSE "dormant"]
    /\ workState = [w \in Work |-> "idle"]
    /\ decision = [w \in Work |-> IF w \in {"siblingStep", "cleanup"} THEN "pending" ELSE "none"]
    /\ routeState = [w \in Work |-> "none"]
    /\ routeGate = [w \in Work |-> TRUE]
    /\ branchGrown = FALSE
    /\ nestedGrown = FALSE
    /\ branchCanceled = FALSE
    /\ cleanupStarted = FALSE
    /\ forcedKill = FALSE
    /\ lateSeen = FALSE
    /\ siblingFinished = FALSE
    /\ siblingRouted = FALSE
    /\ startCount = 0 /\ descendantStartCount = 0
    /\ routeCount = 0 /\ descendantRouteCount = 0
    /\ killStartCount = 0 /\ killDescendantStartCount = 0
    /\ killRouteCount = 0
    /\ killDescendantRouteCount = 0

Live(s) == scopeState[s] \in {"active", "canceling"}
Terminal(w) == workState[w] \in {"done", "cancelled", "dropped"}
KilledDescendant(w) == scopeState[scopeOf[w]] = "killed"

GrowBranch ==
    /\ ~branchGrown
    /\ scopeState["root"] = "active"
    /\ scopeState' = [scopeState EXCEPT !["branch"] = "active"]
    /\ decision' = [decision EXCEPT !["branchStep"] = "pending"]
    /\ branchGrown' = TRUE
    /\ UNCHANGED <<workState, routeState, routeGate, nestedGrown, branchCanceled,
                    cleanupStarted, forcedKill, lateSeen, siblingFinished,
                    siblingRouted, startCount, descendantStartCount,
                    routeCount, descendantRouteCount, killStartCount,
                    killDescendantStartCount, killRouteCount,
                    killDescendantRouteCount>>

GrowNested ==
    /\ branchGrown /\ ~nestedGrown
    /\ scopeState["branch"] = "active"
    /\ scopeState' = [scopeState EXCEPT !["nested"] = "active"]
    /\ decision' = [decision EXCEPT !["nestedStep"] = "pending"]
    /\ nestedGrown' = TRUE
    /\ UNCHANGED <<workState, routeState, routeGate, branchGrown, branchCanceled,
                    cleanupStarted, forcedKill, lateSeen, siblingFinished,
                    siblingRouted, startCount, descendantStartCount,
                    routeCount, descendantRouteCount, killStartCount,
                    killDescendantStartCount, killRouteCount,
                    killDescendantRouteCount>>

Admit(w) ==
    /\ w \in Work
    /\ decision[w] = "pending" /\ workState[w] = "idle"
    /\ Live(scopeOf[w])
    /\ (w = "cleanup" => branchCanceled)
    /\ workState' = [workState EXCEPT ![w] = "admitted"]
    /\ decision' = [decision EXCEPT ![w] = "accepted"]
    /\ UNCHANGED <<scopeState, routeState, routeGate, branchGrown, nestedGrown,
                    branchCanceled, cleanupStarted, forcedKill, lateSeen,
                    siblingFinished, siblingRouted, startCount, descendantStartCount,
                    routeCount, descendantRouteCount, killStartCount,
                    killDescendantStartCount, killRouteCount,
                    killDescendantRouteCount>>

Start(w) ==
    /\ w \in Work
    /\ workState[w] = "admitted" /\ decision[w] = "accepted"
    /\ Live(scopeOf[w])
    /\ (w = "cleanup" => scopeState["branch"] = "canceling")
    /\ (w # "cleanup" => scopeState[scopeOf[w]] = "active")
    /\ workState' = [workState EXCEPT ![w] = "running"]
    /\ cleanupStarted' = (cleanupStarted \/ w = "cleanup")
    /\ startCount' = startCount + 1
    /\ descendantStartCount' = descendantStartCount +
          IF scopeOf[w] \in Descendants THEN 1 ELSE 0
    /\ UNCHANGED <<scopeState, decision, routeState, routeGate, branchGrown,
                    nestedGrown, branchCanceled, forcedKill,
                    lateSeen, siblingFinished, siblingRouted,
                    routeCount, descendantRouteCount,
                    killStartCount, killDescendantStartCount,
                    killRouteCount, killDescendantRouteCount>>

Finish(w) ==
    /\ w \in Work /\ workState[w] = "running"
    /\ workState' = [workState EXCEPT ![w] = "done"]
    /\ siblingFinished' = (siblingFinished \/ w = "siblingStep")
    /\ UNCHANGED <<scopeState, decision, routeState, routeGate, branchGrown,
                    nestedGrown, branchCanceled, cleanupStarted, forcedKill,
                    lateSeen, siblingRouted, startCount, descendantStartCount,
                    routeCount, descendantRouteCount, killStartCount,
                    killDescendantStartCount, killRouteCount,
                    killDescendantRouteCount>>

Route(w) ==
    /\ w \in Work /\ workState[w] = "done"
    /\ routeState[w] = "none"
    /\ routeGate[w] /\ Live(scopeOf[w])
    /\ routeState' = [routeState EXCEPT ![w] = "routed"]
    /\ siblingRouted' = (siblingRouted \/ w = "siblingStep")
    /\ routeCount' = routeCount + 1
    /\ descendantRouteCount' = descendantRouteCount +
          IF scopeOf[w] \in Descendants THEN 1 ELSE 0
    /\ UNCHANGED <<scopeState, workState, decision, routeGate, branchGrown,
                    nestedGrown, branchCanceled, cleanupStarted, forcedKill,
                    lateSeen, siblingFinished, startCount, descendantStartCount,
                    killStartCount, killDescendantStartCount,
                    killRouteCount, killDescendantRouteCount>>

CancelBranch ==
    /\ scopeState["branch"] = "active"
    /\ branchGrown
    /\ scopeState' = [scopeState EXCEPT !["branch"] = "canceling"]
    /\ workState' = [workState EXCEPT
          !["branchStep"] = IF workState["branchStep"] \in {"idle", "admitted"}
                              THEN "cancelled" ELSE @,
          !["nestedStep"] = IF workState["nestedStep"] \in {"idle", "admitted"}
                              THEN "cancelled" ELSE @]
    /\ decision' = [decision EXCEPT
          !["branchStep"] = IF decision["branchStep"] = "pending"
                              THEN "withdrawn" ELSE @,
          !["nestedStep"] = IF decision["nestedStep"] = "pending"
                              THEN "withdrawn" ELSE @]
    /\ branchCanceled' = TRUE
    /\ UNCHANGED <<routeState, routeGate, branchGrown, nestedGrown,
                    cleanupStarted, forcedKill, lateSeen, siblingFinished,
                    siblingRouted, startCount, descendantStartCount,
                    routeCount, descendantRouteCount, killStartCount,
                    killDescendantStartCount, killRouteCount,
                    killDescendantRouteCount>>

KillBranch ==
    /\ scopeState["branch"] = "canceling"
    /\ cleanupStarted
    /\ scopeState' = [scopeState EXCEPT
          !["branch"] = "killed",
          !["nested"] = IF nestedGrown THEN "killed" ELSE @]
    /\ workState' = [w \in Work |->
          IF scopeOf[w] \in Descendants
          THEN IF Terminal(w) THEN workState[w] ELSE "dropped"
          ELSE workState[w]]
    /\ decision' = [w \in Work |->
          IF scopeOf[w] \in Descendants /\ decision[w] = "pending"
          THEN "withdrawn" ELSE decision[w]]
    /\ routeGate' = [w \in Work |->
          IF scopeOf[w] \in Descendants THEN FALSE ELSE routeGate[w]]
    /\ forcedKill' = TRUE
    /\ killStartCount' = startCount
    /\ killDescendantStartCount' = descendantStartCount
    /\ killRouteCount' = routeCount
    /\ killDescendantRouteCount' = descendantRouteCount
    /\ UNCHANGED <<routeState, branchGrown, nestedGrown, branchCanceled,
                    cleanupStarted, lateSeen, siblingFinished, siblingRouted,
                    startCount, descendantStartCount, routeCount, descendantRouteCount>>

LateAnswer ==
    /\ \E w \in {"branchStep", "nestedStep"} : decision[w] = "withdrawn"
    /\ decision' = [w \in Work |->
          IF w \in {"branchStep", "nestedStep"} /\ decision[w] = "withdrawn"
          THEN "late" ELSE decision[w]]
    /\ lateSeen' = TRUE
    /\ UNCHANGED <<scopeState, workState, routeState, routeGate, branchGrown,
                    nestedGrown, branchCanceled, cleanupStarted, forcedKill,
                    siblingFinished, siblingRouted, startCount, descendantStartCount,
                    routeCount, descendantRouteCount, killStartCount,
                    killDescendantStartCount, killRouteCount,
                    killDescendantRouteCount>>

Release ==
    /\ \A w \in Work : Terminal(w) \/ scopeOf[w] = "sibling"
    /\ scopeState' = [s \in Scopes |->
          IF s \in Descendants /\ scopeState[s] = "killed" THEN "released"
          ELSE scopeState[s]]
    /\ UNCHANGED <<workState, decision, routeState, routeGate, branchGrown,
                    nestedGrown, branchCanceled, cleanupStarted, forcedKill,
                    lateSeen, siblingFinished, siblingRouted,
                    startCount, descendantStartCount, routeCount, descendantRouteCount,
                    killStartCount, killDescendantStartCount,
                    killRouteCount, killDescendantRouteCount>>

TerminalStutter ==
    /\ forcedKill /\ siblingRouted
    /\ UNCHANGED vars

Next ==
    \/ GrowBranch
    \/ GrowNested
    \/ \E w \in Work : Admit(w)
    \/ \E w \in Work : Start(w)
    \/ \E w \in Work : Finish(w)
    \/ \E w \in Work : Route(w)
    \/ CancelBranch
    \/ KillBranch
    \/ LateAnswer
    \/ Release
    \/ TerminalStutter

TypeOK ==
    /\ scopeState \in [Scopes -> ScopeState]
    /\ workState \in [Work -> WorkState]
    /\ decision \in [Work -> DecisionState]
    /\ routeState \in [Work -> RouteState]
    /\ routeGate \in [Work -> BOOLEAN]
    /\ branchGrown \in BOOLEAN /\ nestedGrown \in BOOLEAN
    /\ branchCanceled \in BOOLEAN /\ cleanupStarted \in BOOLEAN
    /\ forcedKill \in BOOLEAN /\ lateSeen \in BOOLEAN
    /\ siblingFinished \in BOOLEAN /\ siblingRouted \in BOOLEAN
    /\ startCount \in Nat /\ routeCount \in Nat
    /\ descendantStartCount \in Nat /\ descendantRouteCount \in Nat
    /\ killStartCount \in Nat /\ killDescendantStartCount \in Nat
    /\ killRouteCount \in Nat /\ killDescendantRouteCount \in Nat

HistoryFacts ==
    /\ nestedGrown => branchGrown
    /\ branchCanceled => branchGrown
    /\ cleanupStarted => branchCanceled
    /\ forcedKill => cleanupStarted /\ branchCanceled
    /\ siblingRouted => siblingFinished
    /\ lateSeen => branchCanceled
    /\ (scopeState["branch"] = "killed" =>
          descendantStartCount = killDescendantStartCount
          /\ descendantRouteCount = killDescendantRouteCount)
    /\ (nestedGrown /\ scopeState["nested"] = "killed" =>
          descendantRouteCount = killDescendantRouteCount)

KilledBoundary ==
    /\ \A s \in Descendants : scopeState[s] = "killed" =>
          \A w \in Work : scopeOf[w] = s =>
              workState[w] \notin {"admitted", "running"} /\ ~routeGate[w]
    /\ \A w \in Work : workState[w] = "running" => Live(scopeOf[w])

WithdrawalBoundary ==
    \A w \in {"branchStep", "nestedStep"} :
      decision[w] \in {"withdrawn", "late"} =>
        workState[w] \notin {"admitted", "running"}

SiblingIsolation ==
    siblingFinished /\ scopeState["sibling"] = "active" =>
      workState["siblingStep"] = "done"

ScenarioReached == nestedGrown /\ forcedKill /\ lateSeen /\ siblingRouted
NotReached == ~ScenarioReached

Spec == Init /\ [][Next]_vars
        /\ WF_vars(GrowBranch)
        /\ WF_vars(GrowNested)
        /\ WF_vars(CancelBranch)
        /\ WF_vars(KillBranch)
        /\ WF_vars(LateAnswer)
        /\ WF_vars(\E w \in Work : Admit(w))
        /\ WF_vars(\E w \in Work : Start(w))
        /\ WF_vars(\E w \in Work : Finish(w))
        /\ WF_vars(\E w \in Work : Route(w))
        /\ WF_vars(Release)
====
