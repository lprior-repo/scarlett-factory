---- MODULE TurnFinalDrain ----
EXTENDS Naturals, FiniteSets, Sequences, TLC

Scopes == {"scope-a", "scope-b"}
Copies == {"copy-a", "copy-b"}
Admissions == {"admission-a", "admission-b"}
Routes == {"route-a", "route-b"}
PromptGroups == {"prompt-a"}
CopyStates == {"waiting", "parked", "running", "done", "killed"}
WorkerStates == {"running", "draining", "drained"}
MaxHistory == 16
Phases == {"live", "draining", "final"}

VARIABLES phase, killed, promptGroupKilled, held, releaseList, scopeFailed,
          workerState, copyState, joinMet, admissions, admissionAnswers,
          routeRequests, routeAnswers, startedBeforeKill,
          heldBeforeKill, parkedBeforeKill, joinWasUnmet,
          finalWasBlocked, releaseCount, history, lateRequest, lateRejected,
          lateAccepted, unknownAnswers, survivingRequests

vars == <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed,
           workerState, copyState, joinMet, admissions, admissionAnswers,
           routeRequests, routeAnswers, startedBeforeKill,
           heldBeforeKill, parkedBeforeKill, joinWasUnmet,
           finalWasBlocked, releaseCount, history, lateRequest, lateRejected,
           lateAccepted, unknownAnswers, survivingRequests>>

Init ==
    /\ phase = "live"
    /\ killed = FALSE
    /\ promptGroupKilled = {}
    /\ held = {}
    /\ releaseList = <<>>
    /\ scopeFailed = FALSE
    /\ workerState = "running"
    /\ copyState = [c \in Copies |-> IF c = "copy-a" THEN "waiting" ELSE "parked"]
    /\ joinMet = [c \in Copies |-> FALSE]
    /\ admissions = {"admission-a"}
    /\ admissionAnswers = {}
    /\ routeRequests = {"route-a"}
    /\ routeAnswers = {}
    /\ startedBeforeKill = FALSE
    /\ heldBeforeKill = FALSE
    /\ parkedBeforeKill = FALSE
    /\ joinWasUnmet = FALSE
    /\ finalWasBlocked = FALSE
    /\ releaseCount = 0
    /\ history = <<>>
    /\ lateRequest = FALSE
    /\ lateRejected = FALSE
    /\ lateAccepted = FALSE
    /\ unknownAnswers = {}
    /\ survivingRequests = {}

StartAdmission ==
    /\ Len(history) < MaxHistory
    /\ phase = "live" /\ ~killed
    /\ "admission-a" \in admissions
    /\ "admission-a" \in admissionAnswers
    /\ ~startedBeforeKill
    /\ held = {}
    /\ startedBeforeKill' = TRUE
    /\ held' = {"scope-a"}
    /\ admissions' = admissions \ {"admission-a"}
    /\ history' = Append(Append(history, "started"), "scope-held")
    /\ UNCHANGED <<phase, killed, promptGroupKilled, releaseList, scopeFailed,
                    workerState, copyState, joinMet, admissionAnswers,
                    routeRequests, routeAnswers, heldBeforeKill,
                    parkedBeforeKill, joinWasUnmet, finalWasBlocked,
                    releaseCount, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

RememberStarted ==
    /\ FALSE
    /\ startedBeforeKill' = TRUE
    /\ history' = Append(history, "started")
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed,
                    workerState, copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, heldBeforeKill,
                    parkedBeforeKill, joinWasUnmet, finalWasBlocked,
                    releaseCount, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

RememberHeld ==
    /\ Len(history) < MaxHistory
    /\ phase = "live" /\ startedBeforeKill /\ ~heldBeforeKill
    /\ heldBeforeKill' = TRUE
    /\ history' = Append(history, "scope-held")
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed,
                    workerState, copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, startedBeforeKill,
                    parkedBeforeKill, joinWasUnmet, finalWasBlocked,
                    releaseCount, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

RememberParked ==
    /\ Len(history) < MaxHistory
    /\ phase = "live" /\ heldBeforeKill /\ ~parkedBeforeKill
    /\ parkedBeforeKill' = TRUE
    /\ history' = Append(history, "parked")
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState,
                    copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, startedBeforeKill,
                    heldBeforeKill, joinWasUnmet, finalWasBlocked,
                    releaseCount, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

RememberUnmetJoin ==
    /\ Len(history) < MaxHistory
    /\ phase = "live" /\ parkedBeforeKill /\ ~joinWasUnmet
    /\ joinWasUnmet' = TRUE
    /\ history' = Append(history, "join-unmet")
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, startedBeforeKill,
                    heldBeforeKill, parkedBeforeKill, finalWasBlocked,
                    releaseCount, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

PromptGroupKill ==
    /\ Len(history) < MaxHistory
    /\ phase = "live" /\ ~killed
    /\ startedBeforeKill /\ heldBeforeKill /\ parkedBeforeKill /\ joinWasUnmet
    /\ killed' = TRUE
    /\ workerState' = "draining"
    /\ scopeFailed' = TRUE
    /\ promptGroupKilled' = PromptGroups
    /\ phase' = "draining"
    /\ copyState' = [copyState EXCEPT !["copy-a"] = "killed", !["copy-b"] = "killed"]
    /\ joinMet' = joinMet
    /\ admissions' = admissions \ {"admission-a"}
    /\ admissionAnswers' = admissionAnswers \ {"admission-a"}
    /\ routeRequests' = routeRequests \ {"route-a"}
    /\ routeAnswers' = routeAnswers \ {"route-a"}
    /\ unknownAnswers' = unknownAnswers \cup (Admissions \cup Routes)
    /\ survivingRequests' = {"admission-b", "route-b"}
    /\ startedBeforeKill' = startedBeforeKill
    /\ heldBeforeKill' = heldBeforeKill
    /\ parkedBeforeKill' = parkedBeforeKill
    /\ joinWasUnmet' = joinWasUnmet
    /\ finalWasBlocked' = finalWasBlocked
    /\ releaseList' = releaseList
    /\ releaseCount' = releaseCount
    /\ held' = held
    /\ lateRequest' = lateRequest
    /\ lateRejected' = lateRejected
    /\ lateAccepted' = FALSE
    /\ history' = Append(history, "prompt-group-killed")
    
AnswerAdmission(a) ==
    /\ a \in admissions \ admissionAnswers
    /\ admissionAnswers' = admissionAnswers \cup {a}
    /\ lateRequest' = lateRequest
    /\ lateRejected' = lateRejected
    /\ lateAccepted' = lateAccepted
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, admissions, routeRequests,
                    routeAnswers, startedBeforeKill, heldBeforeKill,
                    parkedBeforeKill, joinWasUnmet, finalWasBlocked,
                    releaseCount, history, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

AnswerRoute(r) ==
    /\ r \in routeRequests \ routeAnswers
    /\ routeAnswers' = routeAnswers \cup {r}
    /\ lateRequest' = lateRequest
    /\ lateRejected' = lateRejected
    /\ lateAccepted' = lateAccepted
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, startedBeforeKill, heldBeforeKill,
                    parkedBeforeKill, joinWasUnmet, finalWasBlocked,
                    releaseCount, history, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

WithdrawAdmission(a) ==
    /\ killed /\ a \in admissions
    /\ admissions' = admissions \ {a}
    /\ admissionAnswers' = admissionAnswers \ {a}
    /\ lateRequest' = lateRequest
    /\ lateRejected' = lateRejected
    /\ lateAccepted' = lateAccepted
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, routeRequests, routeAnswers,
                    startedBeforeKill, heldBeforeKill, parkedBeforeKill,
                    joinWasUnmet, finalWasBlocked, releaseCount, history,
                    lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

WithdrawRoute(r) ==
    /\ killed /\ r \in routeRequests
    /\ routeRequests' = routeRequests \ {r}
    /\ routeAnswers' = routeAnswers \ {r}
    /\ lateRequest' = lateRequest
    /\ lateRejected' = lateRejected
    /\ lateAccepted' = lateAccepted
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, admissions, admissionAnswers,
                    startedBeforeKill, heldBeforeKill, parkedBeforeKill,
                    joinWasUnmet, finalWasBlocked, releaseCount, history,
                    lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

DrainWorker ==
    /\ phase = "draining" /\ killed
    /\ workerState = "draining"
    /\ workerState' = "drained"
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed,
                    copyState, joinMet, admissions, admissionAnswers, routeRequests,
                    routeAnswers, startedBeforeKill, heldBeforeKill, parkedBeforeKill,
                    joinWasUnmet, finalWasBlocked, releaseCount, history, lateRequest,
                    lateRejected, lateAccepted, unknownAnswers, survivingRequests>>

MaterializeRelease(s) ==
    /\ phase = "draining" /\ killed
    /\ workerState = "drained"
    /\ s \in held
    /\ releaseList' = Append(releaseList, s)
    /\ held' = held \ {s}
    /\ releaseCount' = releaseCount + 1
    /\ lateRequest' = lateRequest
    /\ lateRejected' = lateRejected
    /\ lateAccepted' = lateAccepted
    /\ UNCHANGED <<phase, killed, promptGroupKilled, scopeFailed, workerState, copyState, joinMet,
                    admissions, admissionAnswers, routeRequests,
                    routeAnswers, startedBeforeKill, heldBeforeKill,
                    parkedBeforeKill, joinWasUnmet,
                    finalWasBlocked, history, lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

CanFinalize ==
    workerState = "drained"
    /\ held = {} /\ admissions = {} /\ routeRequests = {}
    /\ \A c \in Copies : copyState[c] \in {"killed", "done"}

AttemptFinal ==
    /\ phase = "draining" /\ killed
    /\ CanFinalize
    /\ phase' = "final"
    /\ finalWasBlocked' = finalWasBlocked
    /\ finalWasBlocked' = IF phase' = "draining" THEN TRUE ELSE finalWasBlocked
    /\ UNCHANGED <<killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, releaseCount,
                    copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, startedBeforeKill,
                    heldBeforeKill, parkedBeforeKill, joinWasUnmet, history,
                    lateRequest, lateRejected, lateAccepted,
                    unknownAnswers, survivingRequests>>

LateStartRequest ==
    /\ ~lateRequest
    /\ lateRequest' = TRUE
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, startedBeforeKill,
                    heldBeforeKill, parkedBeforeKill, joinWasUnmet,
                    finalWasBlocked, releaseCount, history,
                    lateRejected, lateAccepted, unknownAnswers, survivingRequests>>

LateStartReject ==
    /\ lateRequest /\ phase \in {"draining", "final"}
    /\ lateRejected' = TRUE
    /\ lateRequest' = FALSE
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, startedBeforeKill,
                    heldBeforeKill, parkedBeforeKill, joinWasUnmet,
                    finalWasBlocked, releaseCount, history,
                    lateAccepted, unknownAnswers, survivingRequests>>

LateStartAccept ==
    /\ lateRequest /\ phase = "live" /\ ~killed
    /\ lateAccepted' = TRUE
    /\ lateRequest' = FALSE
    /\ UNCHANGED <<phase, killed, promptGroupKilled, held, releaseList, scopeFailed, workerState, copyState, joinMet, admissions, admissionAnswers,
                    routeRequests, routeAnswers, startedBeforeKill,
                    heldBeforeKill, parkedBeforeKill, joinWasUnmet,
                    finalWasBlocked, releaseCount, history,
                    lateRejected, unknownAnswers, survivingRequests>>

StartAfterKill == LateStartAccept

TerminalStutter ==
    /\ phase = "final"
    /\ UNCHANGED vars

Next == PromptGroupKill
    \/ (\E a \in Admissions : AnswerAdmission(a))
    \/ (\E r \in Routes : AnswerRoute(r))
    \/ (\E a \in Admissions : WithdrawAdmission(a))
    \/ (\E r \in Routes : WithdrawRoute(r))
    \/ (\E s \in Scopes : MaterializeRelease(s))
    \/ DrainWorker
    \/ StartAdmission
    \/ RememberHeld
    \/ RememberParked
    \/ RememberUnmetJoin
    \/ AttemptFinal
    \/ LateStartRequest
    \/ LateStartReject
    \/ StartAfterKill
    \/ TerminalStutter

TypeOK ==
    /\ phase \in Phases
    /\ killed \in BOOLEAN
    /\ promptGroupKilled \subseteq PromptGroups
    /\ held \subseteq Scopes
    /\ releaseList \in Seq(Scopes)
    /\ workerState \in WorkerStates
    /\ copyState \in [Copies -> CopyStates]
    /\ joinMet \in [Copies -> BOOLEAN]
    /\ admissions \subseteq Admissions
    /\ admissionAnswers \subseteq Admissions
    /\ routeRequests \subseteq Routes
    /\ routeAnswers \subseteq Routes
    /\ scopeFailed \in BOOLEAN
    /\ releaseCount = Len(releaseList)

ScopesReleasedAtFinal == phase = "final" => held = {}
NoOutstandingAtFinal == phase = "final" => admissions = {} /\ routeRequests = {}
NoRunningOrParkedAtFinal == phase = "final" =>
    \A c \in Copies : copyState[c] \in {"killed", "done"}
NoStartAfterKill == killed => ~lateAccepted
NoLateHold == phase = "final" => held = {}
NoLateRejected == lateRejected
BoundedHistory == Len(history) <= MaxHistory
ReleaseListMatchesHeld == phase = "final" =>
    /\ held = {}
    /\ releaseList = <<"scope-a">>
FinalRequiresDrain == phase = "final" => killed /\ workerState = "drained" /\ releaseCount > 0
NotStartedYet == ~startedBeforeKill /\ phase = "live"

HistoricalEvidence ==
    phase = "final" =>
        /\ startedBeforeKill /\ heldBeforeKill /\ parkedBeforeKill /\ joinWasUnmet

ReachFinal == <> (phase = "final")

KillStep == PromptGroupKill
StartAdmissionStep == StartAdmission
RememberHeldStep == RememberHeld
RememberParkedStep == RememberParked
RememberUnmetJoinStep == RememberUnmetJoin
ReleaseStep == \E s \in Scopes : MaterializeRelease(s)
WithdrawAdmissionStep == \E a \in Admissions : WithdrawAdmission(a)
WithdrawRouteStep == \E r \in Routes : WithdrawRoute(r)
AnswerAdmissionStep == \E a \in Admissions : AnswerAdmission(a)
AnswerRouteStep == \E r \in Routes : AnswerRoute(r)

Spec == Init /\ [][Next]_vars
    /\ WF_vars(StartAdmissionStep)
    /\ WF_vars(RememberHeldStep)
    /\ WF_vars(RememberParkedStep)
    /\ WF_vars(RememberUnmetJoinStep)
    /\ WF_vars(KillStep)
    /\ WF_vars(ReleaseStep)
    /\ WF_vars(DrainWorker)
    /\ WF_vars(WithdrawAdmissionStep)
    /\ WF_vars(WithdrawRouteStep)
    /\ WF_vars(AnswerAdmissionStep)
    /\ WF_vars(AnswerRouteStep)
    /\ WF_vars(AttemptFinal)

THEOREM Spec => []TypeOK
====
