---- MODULE FlowWaitAnswer ----
EXTENDS Naturals, TLC

Winners == {"none", "answer", "cancel"}
RowStates == {"waiting", "settled"}
InboxResults == {"none", "answer", "cancel"}
MaxDeliveries == 2
MaxClaimAttempts == 1

VARIABLES rowState, winner, durableResult, deliveries, acknowledgements,
          computeClaimed, claimAttempts, lateAnswers, inboxResult,
          answerAvailable, cancelAvailable
vars == <<rowState, winner, durableResult, deliveries, acknowledgements,
           computeClaimed, claimAttempts, lateAnswers, inboxResult,
           answerAvailable, cancelAvailable>>

Init ==
    /\ rowState = "waiting" /\ winner = "none" /\ durableResult = FALSE
    /\ deliveries = 0 /\ acknowledgements = 0 /\ computeClaimed = FALSE
    /\ claimAttempts = 0 /\ lateAnswers = 0 /\ inboxResult = "none"
    /\ answerAvailable = TRUE /\ cancelAvailable = TRUE

AnswerWins ==
    /\ answerAvailable /\ winner = "none" /\ deliveries < MaxDeliveries
    /\ rowState' = "settled" /\ winner' = "answer" /\ durableResult' = TRUE
    /\ deliveries' = deliveries + 1 /\ answerAvailable' = FALSE
    /\ inboxResult' = "answer"
    /\ UNCHANGED <<acknowledgements, computeClaimed, claimAttempts,
                    lateAnswers, cancelAvailable>>

CancelWins ==
    /\ cancelAvailable /\ winner = "none"
    /\ rowState' = "settled" /\ winner' = "cancel" /\ durableResult' = TRUE
    /\ cancelAvailable' = FALSE /\ inboxResult' = "cancel"
    /\ UNCHANGED <<deliveries, acknowledgements, computeClaimed,
                    claimAttempts, lateAnswers, answerAvailable>>

LateAnswerAfterCancel ==
    /\ winner = "cancel" /\ answerAvailable /\ deliveries < MaxDeliveries
    /\ deliveries' = deliveries + 1 /\ answerAvailable' = FALSE
    /\ lateAnswers' = lateAnswers + 1
    /\ UNCHANGED <<rowState, winner, durableResult, acknowledgements,
                    computeClaimed, claimAttempts, inboxResult, cancelAvailable>>

LateAnswerBeforeCancel ==
    /\ winner = "answer" /\ cancelAvailable
    /\ UNCHANGED vars

DuplicateAnswerDelivery ==
    /\ ~answerAvailable /\ deliveries < MaxDeliveries /\ deliveries' = deliveries + 1
    /\ UNCHANGED <<rowState, winner, durableResult, acknowledgements,
                    computeClaimed, claimAttempts, lateAnswers, inboxResult,
                    answerAvailable, cancelAvailable>>

DuplicateCancelDelivery ==
    /\ ~cancelAvailable /\ cancelAvailable' = TRUE
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries,
                    acknowledgements, computeClaimed, claimAttempts,
                    lateAnswers, inboxResult, answerAvailable>>

AckLost ==
    /\ deliveries > acknowledgements /\ UNCHANGED vars

Acknowledge ==
    /\ acknowledgements < deliveries /\ acknowledgements' = acknowledgements + 1
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, computeClaimed,
                    claimAttempts, lateAnswers, inboxResult, answerAvailable,
                    cancelAvailable>>

ComputeClaimAttempt ==
    /\ claimAttempts < MaxClaimAttempts /\ claimAttempts' = claimAttempts + 1
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, acknowledgements,
                    computeClaimed, lateAnswers, inboxResult, answerAvailable,
                    cancelAvailable>>

Next == AnswerWins \/ CancelWins \/ LateAnswerAfterCancel \/
        LateAnswerBeforeCancel \/ DuplicateAnswerDelivery \/
        DuplicateCancelDelivery \/ AckLost \/ Acknowledge \/
        ComputeClaimAttempt

TypeOK ==
    /\ rowState \in RowStates /\ winner \in Winners /\ durableResult \in BOOLEAN
    /\ deliveries \in 0..MaxDeliveries /\ acknowledgements \in 0..MaxDeliveries
    /\ computeClaimed \in BOOLEAN /\ claimAttempts \in 0..MaxClaimAttempts
    /\ lateAnswers \in 0..1 /\ inboxResult \in InboxResults
    /\ answerAvailable \in BOOLEAN /\ cancelAvailable \in BOOLEAN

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

Spec == Init /\ [][Next]_vars
====
