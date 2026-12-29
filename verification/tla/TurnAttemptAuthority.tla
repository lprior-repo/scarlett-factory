---- MODULE TurnAttemptAuthority ----
EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS Attempts, Decisions, Scopes, MaxSteps
ScopeOf(a) == "shared"
ParentOf(a) == IF a = "a1" THEN "a0" ELSE a
DecisionAttempt(d) == IF d = "d0" THEN "a0" ELSE IF d = "d1" THEN "b0" ELSE "a1"
DecisionAccepted(d) == d # "reject"

VARIABLES admitted, held, holder, pendingAcquire, acquisitionAck,
          failedScopes, scopeFailureNotices, decisions, decisionHistory,
          started, startHistory, finished, finishHistory, admitHistory,
          ackHistory, eventHistory, stepCount
vars == <<admitted, held, holder, pendingAcquire, acquisitionAck,
          failedScopes, scopeFailureNotices, decisions, decisionHistory,
          started, startHistory, finished, finishHistory, admitHistory,
          ackHistory, eventHistory, stepCount>>

Init ==
    /\ admitted = {} /\ held = {} /\ holder = [s \in Scopes |-> {}]
    /\ pendingAcquire = {} /\ acquisitionAck = {}
    /\ failedScopes = {} /\ scopeFailureNotices = <<>>
    /\ decisions = {} /\ decisionHistory = <<>>
    /\ started = {} /\ startHistory = <<>>
    /\ finished = {} /\ finishHistory = <<>> /\ admitHistory = <<>>
    /\ ackHistory = <<>> /\ eventHistory = <<>> /\ stepCount = 0

CanStep == stepCount < MaxSteps
Bound == stepCount <= MaxSteps

ReceiveDecision(d) ==
    /\ CanStep /\ d \in Decisions /\ d \notin decisions
    /\ decisions' = decisions \cup {d}
    /\ decisionHistory' = Append(decisionHistory, d)
    /\ UNCHANGED <<admitted, held, holder, pendingAcquire, acquisitionAck,
      failedScopes, scopeFailureNotices, started, startHistory, finished,
      finishHistory, admitHistory, ackHistory, eventHistory, stepCount>>

Admit(a) ==
    /\ CanStep /\ a \in Attempts /\ a \notin admitted
    /\ \E d \in decisions : DecisionAttempt(d) = a /\ DecisionAccepted(d)
    /\ (a = "a1" => "a0" \in finished)
    /\ ScopeOf(a) \notin failedScopes
    /\ admitted' = admitted \cup {a}
    /\ held' = held \cup {ScopeOf(a)}
    /\ holder' = [holder EXCEPT ![ScopeOf(a)] = @ \cup {a}]
    /\ pendingAcquire' = pendingAcquire \cup {a}
    /\ admitHistory' = Append(admitHistory, a)
    /\ eventHistory' = Append(eventHistory, [kind |-> "admit", attempt |-> a])
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<acquisitionAck, failedScopes, scopeFailureNotices,
      decisions, decisionHistory, started, startHistory, finished,
      finishHistory, ackHistory>>

StartEffect(a) ==
    /\ CanStep /\ a \in admitted /\ a \notin started /\ a \notin finished
    /\ ScopeOf(a) \in held /\ a \in holder[ScopeOf(a)]
    /\ ScopeOf(a) \notin failedScopes
    /\ \E d \in decisions : DecisionAttempt(d) = a /\ DecisionAccepted(d)
    /\ started' = started \cup {a}
    /\ startHistory' = Append(startHistory, a)
    /\ eventHistory' = Append(eventHistory, [kind |-> "start", attempt |-> a])
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, held, holder, pendingAcquire, acquisitionAck,
      failedScopes, scopeFailureNotices, decisions, decisionHistory,
      finished, finishHistory, admitHistory, ackHistory>>

AcquireAck(a, ok) ==
    /\ CanStep /\ a \in pendingAcquire /\ a \notin acquisitionAck
    /\ acquisitionAck' = acquisitionAck \cup {a}
    /\ pendingAcquire' = pendingAcquire \ {a}
    /\ ackHistory' = Append(ackHistory, [attempt |-> a, ok |-> ok])
    /\ eventHistory' = Append(eventHistory, [kind |-> "ack", attempt |-> a, ok |-> ok])
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, held, holder, failedScopes, scopeFailureNotices,
      decisions, decisionHistory, started, startHistory, finished,
      finishHistory, admitHistory>>

ScopeFailure(s) ==
    /\ CanStep /\ s \in Scopes
    /\ scopeFailureNotices' = Append(scopeFailureNotices, s)
    /\ eventHistory' = Append(eventHistory, [kind |-> "scope_failed", scope |-> s])
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, held, holder, pendingAcquire, acquisitionAck,
      failedScopes, decisions, decisionHistory, started, startHistory,
      finished, finishHistory, admitHistory, ackHistory>>

Finish(a) ==
    /\ CanStep /\ a \in started /\ a \notin finished
    /\ finished' = finished \cup {a}
    /\ finishHistory' = Append(finishHistory, a)
    /\ eventHistory' = Append(eventHistory, [kind |-> "finish", attempt |-> a])
    /\ holder' = [holder EXCEPT ![ScopeOf(a)] = @ \ {a}]
    /\ held' = IF holder'[ScopeOf(a)] = {} THEN held \ {ScopeOf(a)} ELSE held
    /\ stepCount' = stepCount + 1
    /\ UNCHANGED <<admitted, pendingAcquire, acquisitionAck, failedScopes,
      scopeFailureNotices, decisions, decisionHistory, started, startHistory,
      admitHistory, ackHistory>>

RetryAdmitRequired(a) ==
    /\ CanStep /\ a \in Attempts /\ a # "a0" /\ ParentOf(a) \in finished
    /\ a \notin admitted /\ ScopeOf(a) \notin failedScopes
    /\ UNCHANGED vars

Terminal ==
    /\ (stepCount = MaxSteps \/ Attempts \subseteq finished)
    /\ UNCHANGED vars

Next ==
    \/ \E d \in Decisions : ReceiveDecision(d)
    \/ \E a \in Attempts : Admit(a)
    \/ \E a \in Attempts : StartEffect(a)
    \/ \E a \in Attempts, ok \in BOOLEAN : AcquireAck(a, ok)
    \/ \E s \in Scopes : ScopeFailure(s)
    \/ \E a \in Attempts : Finish(a)
    \/ \E a \in Attempts : RetryAdmitRequired(a)
    \/ Terminal

TypeOK ==
    /\ admitted \subseteq Attempts /\ held \subseteq Scopes
    /\ pendingAcquire \subseteq Attempts /\ acquisitionAck \subseteq Attempts
    /\ failedScopes \subseteq Scopes /\ scopeFailureNotices \in Seq(Scopes)
    /\ decisions \subseteq Decisions /\ started \subseteq Attempts
    /\ finished \subseteq Attempts /\ holder \in [Scopes -> SUBSET Attempts]
    /\ decisionHistory \in Seq(Decisions) /\ admitHistory \in Seq(Attempts)
    /\ startHistory \in Seq(Attempts) /\ finishHistory \in Seq(Attempts)
    /\ ackHistory \in Seq([attempt: Attempts, ok: BOOLEAN])
    /\ Len(eventHistory) <= MaxSteps
    /\ stepCount \in 0..MaxSteps

AdmittedStartOnly == started \subseteq admitted
StartHasHeldScope == \A a \in started : ScopeOf(a) \in held \/ a \in finished
MatchingDecision == \A a \in started : \E d \in decisions : DecisionAttempt(d) = a /\ DecisionAccepted(d)
HeldByItsAttempt == \A s \in held : holder[s] # {}
HolderMatchesHeld == \A s \in Scopes : (s \in held) <=> (holder[s] # {})
HistoryMatchesEffects == \A i \in 1..Len(startHistory) : \E j \in 1..Len(admitHistory) : startHistory[i] = admitHistory[j]
ReleaseOnFinish == \A a \in finished : a \notin holder[ScopeOf(a)]

OptimisticStartedPending ==
    /\ \E i \in 1..Len(eventHistory) :
          eventHistory[i] = [kind |-> "start", attempt |-> "a0"]
    /\ "a0" \in pendingAcquire

SuccessfulAckThenLateFailure ==
    /\ \E i, j, k \in 1..Len(eventHistory) :
       i < j /\ j < k /\ eventHistory[i] = [kind |-> "ack", attempt |-> "a0", ok |-> TRUE]
       /\ eventHistory[j] = [kind |-> "start", attempt |-> "a0"]
       /\ eventHistory[k] = [kind |-> "scope_failed", scope |-> "shared"]

AdmitFailureStartFinishWitness ==
    /\ \E i, j, k, l \in 1..Len(eventHistory) : i < j /\ j < k /\ k < l
       /\ eventHistory[i] = [kind |-> "admit", attempt |-> "a0"]
       /\ eventHistory[j] = [kind |-> "scope_failed", scope |-> "shared"]
       /\ eventHistory[k] = [kind |-> "start", attempt |-> "a0"]
       /\ eventHistory[l] = [kind |-> "finish", attempt |-> "a0"]

Inv == TypeOK /\ AdmittedStartOnly /\ StartHasHeldScope /\ MatchingDecision
      /\ HeldByItsAttempt /\ HolderMatchesHeld /\ HistoryMatchesEffects /\ ReleaseOnFinish

Reachable == admitted # {} /\ decisions # {} /\ startHistory # <<>>
Spec == Init /\ [][Next]_vars
====
