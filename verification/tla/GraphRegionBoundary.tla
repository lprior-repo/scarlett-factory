---- MODULE GraphRegionBoundary ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Inputs, Copies

Phases == {"candidate", "rejected", "active", "done"}
BadInputs == Inputs \ {"good"}

VARIABLES input, phase, activeCopies, bodyTokens, completed, exitToken, originalTokens, activated,
          expansionAttempted, foreignAttempted, originalAttempted, originalRejected

LeakingExpansion == input = "leaking_expansion"
ForeignIncoming == input = "foreign_incoming"

vars == <<input, phase, activeCopies, bodyTokens, completed, exitToken, originalTokens, activated,
          expansionAttempted, foreignAttempted, originalAttempted, originalRejected>>

Init ==
    /\ Inputs # {}
    /\ Copies # {}
    /\ "good" \in Inputs
    /\ input \in Inputs
    /\ phase = "candidate"
    /\ activeCopies = {}
    /\ bodyTokens = {}
    /\ completed = {}
    /\ exitToken = FALSE
    /\ originalTokens = 0
    /\ activated = FALSE
    /\ expansionAttempted = FALSE
    /\ foreignAttempted = FALSE
    /\ originalAttempted = FALSE
    /\ originalRejected = FALSE

Reject(i) ==
    /\ i \in BadInputs
    /\ input = i
    /\ phase = "candidate"
    /\ phase' = "rejected"
    /\ UNCHANGED <<input, activeCopies, bodyTokens, completed, exitToken, originalTokens, activated,
                   expansionAttempted, foreignAttempted, originalAttempted, originalRejected>>

RejectExpansion ==
    /\ LeakingExpansion
    /\ phase = "candidate"
    /\ phase' = "rejected"
    /\ expansionAttempted' = TRUE
    /\ UNCHANGED <<input, activeCopies, bodyTokens, completed, exitToken, originalTokens, activated,
                   foreignAttempted, originalAttempted, originalRejected>>

RejectForeign ==
    /\ ForeignIncoming
    /\ phase = "candidate"
    /\ phase' = "rejected"
    /\ foreignAttempted' = TRUE
    /\ UNCHANGED <<input, activeCopies, bodyTokens, completed, exitToken, originalTokens, activated,
                   expansionAttempted, originalAttempted, originalRejected>>

Activate ==
    /\ input = "good"
    /\ phase = "candidate"
    /\ phase' = "active"
    /\ activeCopies' = Copies
    /\ bodyTokens' = Copies
    /\ completed' = {}
    /\ exitToken' = FALSE
    /\ originalTokens' = 0
    /\ activated' = TRUE
    /\ UNCHANGED <<input, expansionAttempted, foreignAttempted, originalAttempted, originalRejected>>

CompleteCopy(c) ==
    /\ c \in Copies
    /\ phase = "active"
    /\ c \in bodyTokens
    /\ c \notin completed
    /\ completed' = completed \cup {c}
    /\ bodyTokens' = bodyTokens
    /\ UNCHANGED <<input, phase, activeCopies, exitToken, originalTokens, activated,
                   expansionAttempted, foreignAttempted, originalAttempted, originalRejected>>

OriginalTokenArrives ==
    /\ phase = "active"
    /\ originalAttempted = FALSE
    /\ originalAttempted' = TRUE
    /\ originalRejected' = TRUE
    /\ originalTokens' = 0
    /\ UNCHANGED <<input, phase, activeCopies, bodyTokens, completed, exitToken, activated,
                   expansionAttempted, foreignAttempted>>

Exit ==
    /\ phase = "active"
    /\ activeCopies # {}
    /\ completed = activeCopies
    /\ bodyTokens = activeCopies
    /\ phase' = "done"
    /\ exitToken' = TRUE
    /\ UNCHANGED <<input, activeCopies, bodyTokens, completed, originalTokens, activated,
                   expansionAttempted, foreignAttempted, originalAttempted, originalRejected>>

Terminal ==
    /\ phase \in {"rejected", "done"}
    /\ UNCHANGED vars

Next ==
    \/ \E i \in BadInputs : Reject(i)
    \/ RejectExpansion
    \/ RejectForeign
    \/ Activate
    \/ \E c \in Copies : CompleteCopy(c)
    \/ OriginalTokenArrives
    \/ Exit
    \/ Terminal

TypeOK ==
    /\ input \in Inputs
    /\ phase \in Phases
    /\ activeCopies \subseteq Copies
    /\ bodyTokens \subseteq Copies
    /\ completed \subseteq Copies
    /\ exitToken \in BOOLEAN
    /\ originalTokens \in Nat
    /\ activated \in BOOLEAN
    /\ expansionAttempted \in BOOLEAN
    /\ foreignAttempted \in BOOLEAN
    /\ originalAttempted \in BOOLEAN
    /\ originalRejected \in BOOLEAN

RejectBeforeActivation ==
    /\ phase = "rejected" => input \in BadInputs
    /\ phase = "rejected" => ~activated
    /\ phase = "rejected" => activeCopies = {}
    /\ phase = "rejected" => bodyTokens = {}

NoLeakExpansion ==
    /\ phase = "candidate" => activeCopies = {}
    /\ phase = "candidate" => bodyTokens = {}
    /\ phase = "candidate" => ~activated

NoForeignIncoming ==
    /\ activeCopies \subseteq Copies
    /\ bodyTokens \subseteq activeCopies
    /\ completed \subseteq activeCopies

NoBadActivation ==
    activated => ~LeakingExpansion /\ ~ForeignIncoming

NoOriginalTokenSlip ==
    originalTokens = 0

NoOriginalAttempt ==
    ~originalAttempted

BoundaryAttemptsAreRejected ==
    /\ expansionAttempted => phase = "rejected"
    /\ foreignAttempted => phase = "rejected"
    /\ originalAttempted => originalTokens = 0
    /\ originalAttempted => originalRejected

ExitWaitsForActiveCopies ==
    /\ exitToken => phase = "done"
    /\ phase = "done" => completed = activeCopies
    /\ phase = "active" => ~exitToken

ActivationShape ==
    /\ activated => input = "good"
    /\ activated => activeCopies = Copies
    /\ activated => bodyTokens = Copies

Safety ==
    /\ TypeOK
    /\ RejectBeforeActivation
    /\ NoLeakExpansion
    /\ NoForeignIncoming
    /\ NoBadActivation
    /\ NoOriginalTokenSlip
    /\ BoundaryAttemptsAreRejected
    /\ ExitWaitsForActiveCopies
    /\ ActivationShape

Spec == Init /\ [][Next]_vars

====
