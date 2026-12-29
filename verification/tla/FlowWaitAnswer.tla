---- MODULE FlowWaitAnswer ----
EXTENDS Naturals, TLC

Winners == {"none", "answer", "cancel"}
RowStates == {"waiting", "settled"}
MaxDeliveries == 2
MaxClaimAttempts == 1

VARIABLES rowState, winner, durableResult, deliveries, acknowledgements,
          computeClaimed, claimAttempts, answerAvailable, cancelAvailable
vars == <<rowState, winner, durableResult, deliveries, acknowledgements,
           computeClaimed, claimAttempts, answerAvailable, cancelAvailable>>

Init ==
    /\ rowState = "waiting" /\ winner = "none" /\ durableResult = FALSE
    /\ deliveries = 0 /\ acknowledgements = 0 /\ computeClaimed = FALSE
    /\ claimAttempts = 0 /\ answerAvailable = TRUE /\ cancelAvailable = TRUE

AnswerWins ==
    /\ answerAvailable /\ winner = "none" /\ deliveries < MaxDeliveries
    /\ rowState' = "settled" /\ winner' = "answer" /\ durableResult' = TRUE
    /\ deliveries' = deliveries + 1 /\ answerAvailable' = FALSE
    /\ UNCHANGED <<acknowledgements, computeClaimed, claimAttempts, cancelAvailable>>

AnswerLoses ==
    /\ answerAvailable /\ winner # "none" /\ deliveries < MaxDeliveries
    /\ UNCHANGED vars

DuplicateAnswerDelivery ==
    /\ ~answerAvailable /\ deliveries < MaxDeliveries /\ deliveries' = deliveries + 1
    /\ UNCHANGED <<rowState, winner, durableResult, acknowledgements, computeClaimed,
                    claimAttempts, answerAvailable, cancelAvailable>>

CancelWins ==
    /\ cancelAvailable /\ winner = "none"
    /\ rowState' = "settled" /\ winner' = "cancel" /\ durableResult' = TRUE
    /\ cancelAvailable' = FALSE
    /\ UNCHANGED <<deliveries, acknowledgements, computeClaimed, claimAttempts,
                    answerAvailable>>

CancelLoses ==
    /\ cancelAvailable /\ winner # "none" /\ UNCHANGED vars

DuplicateCancelDelivery ==
    /\ ~cancelAvailable /\ cancelAvailable' = TRUE
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, acknowledgements,
                    computeClaimed, claimAttempts, answerAvailable>>

AckLost ==
    /\ deliveries > acknowledgements /\ UNCHANGED vars

Acknowledge ==
    /\ acknowledgements < deliveries /\ acknowledgements' = acknowledgements + 1
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, computeClaimed,
                    claimAttempts, answerAvailable, cancelAvailable>>

ComputeClaimAttempt ==
    /\ claimAttempts < MaxClaimAttempts /\ claimAttempts' = claimAttempts + 1
    /\ UNCHANGED <<rowState, winner, durableResult, deliveries, acknowledgements,
                    computeClaimed, answerAvailable, cancelAvailable>>

Next == AnswerWins \/ AnswerLoses \/ DuplicateAnswerDelivery \/
        CancelWins \/ CancelLoses \/ DuplicateCancelDelivery \/
        AckLost \/ Acknowledge \/ ComputeClaimAttempt

TypeOK ==
    /\ rowState \in RowStates /\ winner \in Winners /\ durableResult \in BOOLEAN
    /\ deliveries \in 0..MaxDeliveries /\ acknowledgements \in 0..MaxDeliveries
    /\ computeClaimed \in BOOLEAN /\ claimAttempts \in 0..MaxClaimAttempts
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

WinnerStable ==
    winner # "none" => durableResult /\ rowState = "settled"

Spec == Init /\ [][Next]_vars
====
