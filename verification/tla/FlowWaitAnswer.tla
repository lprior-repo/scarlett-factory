---- MODULE FlowWaitAnswer ----
EXTENDS Naturals, TLC

Winners == {"none", "answer", "cancel"}
RowStates == {"waiting", "settled"}
InboxResults == {"none", "answer", "cancel"}
MaxDeliveries == 2
MaxClaimAttempts == 1

VARIABLES rowState, winner, durableResult, deliveries, acknowledgements, computeClaimed, claimAttempts, lateAnswers, inboxResult, answerAvailable, cancelAvailable, inboxOccupied, inboxKey, inboxBody, firstBody, duplicateRejected
vars == <<rowState, winner, durableResult, deliveries, acknowledgements, computeClaimed, claimAttempts, lateAnswers, inboxResult, answerAvailable, cancelAvailable, inboxOccupied, inboxKey, inboxBody, firstBody, duplicateRejected>>

Init ==
    /\ rowState = "waiting" /\ winner = "none" /\ durableResult = FALSE
    /\ deliveries = 0 /\ acknowledgements = 0 /\ computeClaimed = FALSE
    /\ claimAttempts = 0 /\ lateAnswers = 0 /\ inboxResult = "none"
    /\ answerAvailable = TRUE /\ cancelAvailable = TRUE
    /\ inboxOccupied = FALSE /\ inboxKey = "none" /\ inboxBody = "none"
    /\ firstBody = "none" /\ duplicateRejected = FALSE

AnswerWins ==
    /\ answerAvailable /\ winner = "none" /\ deliveries < MaxDeliveries /\ ~inboxOccupied
    /\ rowState' = "settled" /\ winner' = "answer" /\ durableResult' = TRUE
    /\ deliveries' = deliveries + 1 /\ answerAvailable' = FALSE
    /\ inboxResult' = "answer" /\ inboxOccupied' = TRUE /\ inboxKey' = "wait-1"
    /\ inboxBody' = "answer-body" /\ firstBody' = "answer-body"
    /\ UNCHANGED <<acknowledgements, computeClaimed, claimAttempts,
                    lateAnswers, cancelAvailable, duplicateRejected>>

CancelWins ==
    /\ cancelAvailable /\ winner = "none" /\ ~inboxOccupied
    /\ rowState' = "settled" /\ winner' = "cancel" /\ durableResult' = TRUE
    /\ cancelAvailable' = FALSE /\ inboxResult' = "cancel"
    /\ inboxOccupied' = TRUE /\ inboxKey' = "wait-1"
    /\ inboxBody' = "cancel-body" /\ firstBody' = "cancel-body"
    /\ UNCHANGED <<deliveries, acknowledgements, computeClaimed,
                    claimAttempts, lateAnswers, answerAvailable, duplicateRejected>>

LateAnswerAfterCancel ==
    /\ winner = "cancel" /\ answerAvailable /\ deliveries < MaxDeliveries
    /\ deliveries' = deliveries + 1 /\ answerAvailable' = FALSE
    /\ lateAnswers' = lateAnswers + 1
    /\ UNCHANGED <<rowState, winner, durableResult, acknowledgements,
                    computeClaimed, claimAttempts, inboxResult, cancelAvailable,
                    inboxOccupied, inboxKey, inboxBody, firstBody, duplicateRejected>>

LateAnswerBeforeCancel ==
    /\ winner = "answer" /\ cancelAvailable
    /\ UNCHANGED vars

OccupiedKeyRefusal ==
    /\ inboxOccupied /\ inboxKey = "wait-1" /\ winner # "none"
    /\ duplicateRejected' = TRUE
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, acknowledgements, computeClaimed, claimAttempts, lateAnswers, inboxResult, answerAvailable, cancelAvailable, inboxOccupied, inboxKey, inboxBody, firstBody>>

DuplicateAnswerDelivery ==
    /\ ~answerAvailable /\ deliveries < MaxDeliveries /\ deliveries' = deliveries + 1
    /\ UNCHANGED <<rowState, winner, durableResult, acknowledgements,
                    computeClaimed, claimAttempts, lateAnswers, inboxResult,
                    answerAvailable, cancelAvailable, inboxOccupied, inboxKey, inboxBody, firstBody, duplicateRejected>>

DuplicateCancelDelivery ==
    /\ ~cancelAvailable /\ cancelAvailable' = TRUE
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries,
                    acknowledgements, computeClaimed, claimAttempts,
                    lateAnswers, inboxResult, answerAvailable,
                    inboxOccupied, inboxKey, inboxBody, firstBody, duplicateRejected>>

AckLost ==
    /\ deliveries > acknowledgements /\ UNCHANGED vars

Acknowledge ==
    /\ acknowledgements < deliveries /\ acknowledgements' = acknowledgements + 1
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, computeClaimed,
                    claimAttempts, lateAnswers, inboxResult, answerAvailable,
                    cancelAvailable, inboxOccupied, inboxKey, inboxBody,
                    firstBody, duplicateRejected>>

ComputeClaimAttempt ==
    /\ claimAttempts < MaxClaimAttempts /\ claimAttempts' = claimAttempts + 1
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, acknowledgements,
                    computeClaimed, lateAnswers, inboxResult, answerAvailable,
                    cancelAvailable, inboxOccupied, inboxKey, inboxBody,
                    firstBody, duplicateRejected>>

Next == AnswerWins \/ CancelWins \/ LateAnswerAfterCancel \/
        LateAnswerBeforeCancel \/ OccupiedKeyRefusal \/ DuplicateAnswerDelivery \/
        DuplicateCancelDelivery \/ AckLost \/ Acknowledge \/
        ComputeClaimAttempt

TypeOK ==
    /\ rowState \in RowStates /\ winner \in Winners /\ durableResult \in BOOLEAN
    /\ deliveries \in 0..MaxDeliveries /\ acknowledgements \in 0..MaxDeliveries
    /\ computeClaimed \in BOOLEAN /\ claimAttempts \in 0..MaxClaimAttempts
    /\ lateAnswers \in 0..1 /\ inboxResult \in InboxResults
    /\ answerAvailable \in BOOLEAN /\ cancelAvailable \in BOOLEAN
    /\ inboxOccupied \in BOOLEAN /\ inboxKey \in {"none", "wait-1"}
    /\ inboxBody \in {"none", "answer-body", "cancel-body"}
    /\ firstBody \in {"none", "answer-body", "cancel-body"}
    /\ duplicateRejected \in BOOLEAN

ExactlyOneWinner ==
    /\ (rowState = "waiting") <=> (winner = "none")
    /\ rowState = "settled" => (winner = "answer" \/ winner = "cancel")

SettledResultDurable ==
    rowState = "settled" => winner # "none" /\ durableResult

NoComputeWorkerClaim ==
    ~computeClaimed

ClaimAttemptRejected ==
    claimAttempts > 0 => ~computeClaimed

OutcomeMatchesWinner ==
    /\ (winner = "none") <=> (inboxResult = "none")
    /\ (winner = "answer") => (inboxResult = "answer")
    /\ (winner = "cancel") => (inboxResult = "cancel")

LateAnswerNoInboxResult ==
    lateAnswers = 0 \/ inboxResult = "cancel"

LateAnswerNoOutcomeChange ==
    lateAnswers = 0 \/
        (rowState = "settled" /\ winner = "cancel" /\ durableResult
         /\ inboxResult = "cancel")

LateAnswerRaceWitness == lateAnswers = 1

WinnerFirstBodyMatches ==
    /\ (winner = "answer" => firstBody = "answer-body")
    /\ (winner = "cancel" => firstBody = "cancel-body")

FirstWriterBodyPreserved == duplicateRejected => inboxOccupied /\ inboxKey = "wait-1" /\ inboxBody = firstBody /\ firstBody # "none"

Witness30 == duplicateRejected /\ inboxBody = firstBody /\ firstBody # "none"

Spec == Init /\ [][Next]_vars
====
