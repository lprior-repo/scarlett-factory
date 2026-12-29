---- MODULE TurnAttemptAuthority ----
EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS Attempts, Decisions, Scopes, MaxSteps

Nodes == {"left", "right"}
ScopeOf(a) == "shared"
NodeOf(a) == IF a = "a0" THEN "left" ELSE IF a = "a1" THEN "left" ELSE "right"
ParentOf(a) == IF a = "a1" THEN "a0" ELSE a
DecisionAttempt(d) == IF d = "d0" THEN "a0" ELSE IF d = "d1" THEN "b0" ELSE "a1"
DecisionAccepted(d) == d # "reject"

VARIABLES admitted, held, holder, failedScopes, decisions, decisionHistory,
          started, startHistory, finished, finishHistory, admitHistory,
          stepCount
vars == <<admitted, held, holder, failedScopes, decisions, decisionHistory,
          started, startHistory, finished, finishHistory, admitHistory,
          stepCount>>

Init ==
    /\ admitted = {}
    /\ held = {}
    /\ holder = [s \in Scopes |-> {}]
    /\ failedScopes = {}
    /\ decisions = {}
    /\ decisionHistory = <<>>
    /\ started = {}
    /\ startHistory = <<>>
    /\ finished = {}
    /\ finishHistory = <<>>
    /\ admitHistory = <<>>
    /\ stepCount = 0

CanStep == stepCount < MaxSteps
Bound == stepCount <= MaxSteps

ReceiveDecision(d) ==
    /\ CanStep /\ d \in Decisions /\ d \notin decisions
    /\ decisions' = decisions \cup {d}
    /\ decisionHistory' = Append(decisionHistory, d)
    /\ UNCHANGED <<admitted, held, holder, failedScopes, started, startHistory,
                    finished, finishHistory, admitHistory, stepCount>>

Admit(a) ==
    /\ CanStep /\ a \in Attempts /\ a \notin admitted
    /\ \E d \in decisions : DecisionAttempt(d) = a /\ DecisionAccepted(d)
    /\ (a = "a1" => "a0" \in finished)
    /\ ScopeOf(a) \notin failedScopes
    /\ admitted' = admitted \cup {a}
    /\ admitHistory' = Append(admitHistory, a)
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<held, holder, failedScopes, decisions, decisionHistory,
                    started, startHistory, finished, finishHistory>>

HoldScope(a) ==
    /\ CanStep /\ a \in admitted
    /\ a \notin started /\ a \notin finished
    /\ ScopeOf(a) \notin failedScopes
    /\ a \notin holder[ScopeOf(a)]
    /\ held' = held \cup {ScopeOf(a)}
    /\ holder' = [holder EXCEPT ![ScopeOf(a)] = @ \cup {a}]
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, failedScopes, decisions, decisionHistory,
                    started, startHistory, finished, finishHistory, admitHistory>>

StartEffect(a) ==
    /\ CanStep /\ a \in admitted /\ a \notin started /\ a \notin finished
    /\ ScopeOf(a) \in held /\ a \in holder[ScopeOf(a)]
    /\ ScopeOf(a) \notin failedScopes
    /\ \E d \in decisions : DecisionAttempt(d) = a /\ DecisionAccepted(d)
    /\ started' = started \cup {a}
    /\ startHistory' = Append(startHistory, a)
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, held, holder, failedScopes, decisions,
                    decisionHistory, finished, finishHistory, admitHistory>>

ScopeFailure(s) ==
    /\ CanStep /\ s \in Scopes /\ s \notin failedScopes
    /\ s \notin held
    /\ \A a \in started : ScopeOf(a) # s
    /\ failedScopes' = failedScopes \cup {s}
    /\ held' = held \ {s}
    /\ holder' = [holder EXCEPT ![s] = {}]
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, decisions, decisionHistory, started, startHistory,
                    finished, finishHistory, admitHistory>>

Finish(a) ==
    /\ CanStep /\ a \in started /\ a \notin finished
    /\ finished' = finished \cup {a}
    /\ finishHistory' = Append(finishHistory, a)
    /\ holder' = [holder EXCEPT ![ScopeOf(a)] = @ \ {a}]
    /\ held' = IF holder'[ScopeOf(a)] = {} THEN held \ {ScopeOf(a)} ELSE held
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, failedScopes, decisions, decisionHistory,
                    started, startHistory, admitHistory>>

RetryAdmitRequired(a) ==
    /\ CanStep /\ a \in Attempts /\ a # "a0" /\ ParentOf(a) \in finished
    /\ a \notin admitted /\ a \notin started /\ a \notin finished
    /\ ScopeOf(a) \notin failedScopes
    /\ UNCHANGED <<admitted, held, holder, failedScopes, decisions,
                    decisionHistory, started, startHistory, finished,
                    finishHistory, admitHistory>>
    /\ stepCount' = stepCount

Terminal ==
    /\ (stepCount = MaxSteps \/ (Attempts \subseteq finished) \/ (failedScopes = Scopes))
    /\ UNCHANGED vars

Next ==
    \/ \E d \in Decisions : ReceiveDecision(d)
    \/ \E a \in Attempts : Admit(a)
    \/ \E a \in Attempts : HoldScope(a)
    \/ \E a \in Attempts : StartEffect(a)
    \/ \E s \in Scopes : ScopeFailure(s)
    \/ \E a \in Attempts : Finish(a)
    \/ \E a \in Attempts : RetryAdmitRequired(a)
    \/ Terminal

TypeOK ==
    /\ admitted \subseteq Attempts /\ held \subseteq Scopes
    /\ failedScopes \subseteq Scopes /\ decisions \subseteq Decisions
    /\ started \subseteq Attempts /\ finished \subseteq Attempts
    /\ holder \in [Scopes -> SUBSET Attempts]
    /\ decisionHistory \in Seq(Decisions)
    /\ admitHistory \in Seq(Attempts)
    /\ startHistory \in Seq(Attempts)
    /\ finishHistory \in Seq(Attempts)
    /\ stepCount \in 0..MaxSteps

AdmittedStartOnly == started \subseteq admitted
StartHasHeldScope == \A a \in started : ScopeOf(a) \in held \/ a \in finished
NoStartAfterScopeFailure == \A a \in started : ScopeOf(a) \notin failedScopes
MatchingDecision ==
    \A a \in started : \E d \in decisions : DecisionAttempt(d) = a /\ DecisionAccepted(d)
HeldByItsAttempt == \A s \in held : holder[s] # {}
HolderMatchesHeld == \A s \in Scopes : (s \in held) <=> (holder[s] # {})
NoSharedStart ==
    ~\E a, b \in started : a # b /\ ScopeOf(a) = ScopeOf(b)
SharedReacquireWitness ==
    /\ "a0" \in finished
    /\ \E i \in 1..Len(admitHistory) : admitHistory[i] = "b0"
    /\ "b0" \in started
    /\ "b0" \in holder[ScopeOf("b0")]
    /\ \E i \in 1..Len(finishHistory) : finishHistory[i] = "a0"
RetryNeedsFreshAdmission ==
    \A a \in started : a = "a1" =>
        ParentOf(a) \in finished /\ (\E i \in 1..Len(admitHistory) : admitHistory[i] = a)
HistoryMatchesEffects ==
    \A i \in 1..Len(startHistory) :
        \E j \in 1..Len(admitHistory) : startHistory[i] = admitHistory[j]
ReleaseOnFinish ==
    \A a \in finished : a \notin holder[ScopeOf(a)]
HistoricalFactsIndependent ==
    /\ \A d \in decisions : \E i \in 1..Len(decisionHistory) : decisionHistory[i] = d
    /\ \A a \in admitted : \E i \in 1..Len(admitHistory) : admitHistory[i] = a
    /\ startHistory # <<>> => admitted # {}

Inv == TypeOK /\ AdmittedStartOnly /\ StartHasHeldScope /\ NoStartAfterScopeFailure
      /\ MatchingDecision /\ HeldByItsAttempt /\ HolderMatchesHeld
      /\ RetryNeedsFreshAdmission /\ HistoryMatchesEffects /\ ReleaseOnFinish
      /\ HistoricalFactsIndependent

Reachable ==
    /\ admitted # {} /\ decisions # {} /\ startHistory # <<>>
CoverNotReached == ~Reachable

Spec == Init /\ [][Next]_vars
====
