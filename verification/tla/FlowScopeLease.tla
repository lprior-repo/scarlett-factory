---- MODULE FlowScopeLease ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANT MaxIncarnation

Machines == {"machine-a", "machine-b"}
Workers == {"worker-a", "worker-b"}
Phases == {"acquiring", "held", "releasing", "released"}
LeaseKinds == {"none", "acquire", "release"}
Reports == {"none", "acquired", "released"}
Incarnations == 0..MaxIncarnation
ASSUME MaxIncarnation >= 3

VARIABLES phase, machine, incarnation, worker, leaseKind, leaseValid,
          reportKind, reportMachine, reportIncarnation, reportWorker,
          reportAccepted, reportRejected, retired, releasedByMachine,
          lastReleaseIncarnation, heldMachine

vars == <<phase, machine, incarnation, worker, leaseKind, leaseValid,
           reportKind, reportMachine, reportIncarnation, reportWorker,
           reportAccepted, reportRejected, retired, releasedByMachine,
           lastReleaseIncarnation, heldMachine>>

Init ==
    /\ phase = "released"
    /\ machine = "none"
    /\ incarnation = 0
    /\ worker = "none"
    /\ leaseKind = "none"
    /\ leaseValid = FALSE
    /\ reportKind = "none"
    /\ reportMachine = "none"
    /\ reportIncarnation = 0
    /\ reportWorker = "none"
    /\ reportAccepted = FALSE
    /\ reportRejected = FALSE
    /\ retired = {}
    /\ releasedByMachine = "none"
    /\ lastReleaseIncarnation = 0
    /\ heldMachine = [i \in 1..MaxIncarnation |-> "none"]

BeginAcquire ==
    /\ phase = "released"
    /\ incarnation < MaxIncarnation
    /\ \E m \in Machines, w \in Workers:
        /\ phase' = "acquiring"
        /\ machine' = m
        /\ incarnation' = incarnation + 1
        /\ worker' = w
        /\ leaseKind' = "acquire"
        /\ leaseValid' = TRUE
        /\ heldMachine' = [heldMachine EXCEPT ![incarnation + 1] = m]
        /\ UNCHANGED <<reportKind, reportMachine, reportIncarnation, reportWorker,
                       reportAccepted, reportRejected, retired, releasedByMachine,
                       lastReleaseIncarnation>>

LoseAcquireLease ==
    /\ phase = "acquiring"
    /\ leaseKind = "acquire"
    /\ leaseValid
    /\ leaseValid' = FALSE
    /\ UNCHANGED <<phase, machine, incarnation, worker, leaseKind,
                    reportKind, reportMachine, reportIncarnation, reportWorker,
                    reportAccepted, reportRejected, retired, releasedByMachine,
                    lastReleaseIncarnation, heldMachine>>

StartRelease ==
    /\ phase = "held"
    /\ leaseKind = "none"
    /\ phase' = "releasing"
    /\ leaseKind' = "release"
    /\ leaseValid' = TRUE
    /\ UNCHANGED <<machine, incarnation, worker, reportKind, reportMachine,
                    reportIncarnation, reportWorker,                        reportAccepted, reportRejected, retired, releasedByMachine,
                       lastReleaseIncarnation, heldMachine>>

LoseReleaseLease ==
    /\ phase = "releasing"
    /\ leaseKind = "release"
    /\ leaseValid
    /\ leaseValid' = FALSE
    /\ UNCHANGED <<phase, machine, incarnation, worker, leaseKind,
                    reportKind, reportMachine, reportIncarnation, reportWorker,
                    reportAccepted, reportRejected, retired, releasedByMachine,
                    lastReleaseIncarnation, heldMachine>>

ReplaceAfterLeaseLoss ==
    /\ phase \in {"acquiring", "releasing"}
    /\ ~leaseValid
    /\ phase' = "released"
    /\ machine' = "none"
    /\ worker' = "none"
    /\ leaseKind' = "none"
    /\ leaseValid' = FALSE
    /\ retired' = retired \cup {incarnation}
    /\ UNCHANGED <<incarnation, reportKind, reportMachine, reportIncarnation,
                    reportWorker, reportAccepted, reportRejected,
                    releasedByMachine,                     lastReleaseIncarnation, heldMachine>>

WorkerReport ==
    /\ reportKind = "none"
    /\ \E k \in {"acquired", "released"}, m \in Machines,
         i \in 1..MaxIncarnation, w \in Workers:
        /\ reportKind' = k
        /\ reportMachine' = m
        /\ reportIncarnation' = i
        /\ reportWorker' = w
        /\ reportAccepted' = FALSE
        /\ reportRejected' = FALSE
        /\ UNCHANGED <<phase, machine, incarnation, worker, leaseKind,
                       leaseValid, retired, releasedByMachine,
                       lastReleaseIncarnation, heldMachine>>

ApplyReport ==
    /\ reportKind # "none"
    /\ IF reportKind = "acquired"
          THEN phase = "acquiring" /\ leaseKind = "acquire" /\ leaseValid
               /\ reportMachine = machine /\ reportIncarnation = incarnation
               /\ reportWorker = worker
          ELSE phase = "releasing" /\ leaseKind = "release" /\ leaseValid
               /\ reportMachine = machine /\ reportIncarnation = incarnation
               /\ reportWorker = worker
    /\ IF reportKind = "acquired"
          THEN phase' = "held"
               /\ leaseKind' = "none"
               /\ leaseValid' = FALSE
          ELSE phase' = "released"
               /\ machine' = "none"
               /\ worker' = "none"
               /\ leaseKind' = "none"
               /\ leaseValid' = FALSE
               /\ releasedByMachine' = reportMachine
               /\ lastReleaseIncarnation' = reportIncarnation
    /\ reportAccepted' = TRUE
    /\ reportKind' = "none"
    /\ reportMachine' = "none"
    /\ reportIncarnation' = 0
    /\ reportWorker' = "none"
    /\ UNCHANGED <<incarnation, reportRejected, retired, heldMachine>>
    /\ IF reportKind = "acquired"
          THEN UNCHANGED <<machine, worker, releasedByMachine, lastReleaseIncarnation>>
          ELSE UNCHANGED <<reportRejected>>

RejectReport ==
    /\ reportKind # "none"
    /\ ~((reportKind = "acquired") /\ (phase = "acquiring") /\
         (leaseKind = "acquire") /\ leaseValid /\
         (reportMachine = machine) /\ (reportIncarnation = incarnation) /\
         (reportWorker = worker))
    /\ ~((reportKind = "released") /\ (phase = "releasing") /\
         (leaseKind = "release") /\ leaseValid /\
         (reportMachine = machine) /\ (reportIncarnation = incarnation) /\
         (reportWorker = worker))
    /\ reportRejected' = TRUE
    /\ reportKind' = "none"
    /\ reportMachine' = "none"
    /\ reportIncarnation' = 0
    /\ reportWorker' = "none"
    /\ UNCHANGED <<phase, machine, incarnation, worker, leaseKind, leaseValid,
                    reportAccepted, retired, releasedByMachine,
                    lastReleaseIncarnation, heldMachine>>

Stutter == UNCHANGED vars

Next == BeginAcquire \/ LoseAcquireLease \/ StartRelease \/ LoseReleaseLease
        \/ ReplaceAfterLeaseLoss \/ WorkerReport \/ ApplyReport \/ RejectReport
        \/ Stutter

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ phase \in Phases
    /\ heldMachine \in [1..MaxIncarnation -> Machines \cup {"none"}]
    /\ machine \in Machines \cup {"none"}
    /\ incarnation \in Incarnations
    /\ worker \in Workers \cup {"none"}
    /\ leaseKind \in LeaseKinds
    /\ leaseValid \in BOOLEAN
    /\ reportKind \in Reports
    /\ reportMachine \in Machines \cup {"none"}
    /\ reportIncarnation \in Incarnations
    /\ reportWorker \in Workers \cup {"none"}
    /\ heldMachine \in [1..MaxIncarnation -> Machines \cup {"none"}]
    /\ reportAccepted \in BOOLEAN
    /\ reportRejected \in BOOLEAN
    /\ retired \subseteq 1..MaxIncarnation
    /\ releasedByMachine \in Machines \cup {"none"}
    /\ lastReleaseIncarnation \in Incarnations

PhaseShape ==
    /\ phase = "acquiring" => leaseKind = "acquire" /\ machine \in Machines
    /\ phase = "held" => leaseKind = "none" /\ machine \in Machines
    /\ phase = "releasing" => leaseKind = "release" /\ machine \in Machines
    /\ phase = "released" => leaseKind = "none" /\ machine = "none"

NoWrongMachineRelease ==
    lastReleaseIncarnation = 0 \/
    releasedByMachine = heldMachine[lastReleaseIncarnation]

NoResurrection ==
    phase = "released" \/ incarnation \notin retired

AcceptedReportWasCurrent ==
    reportAccepted => reportKind = "none"

RejectedLateReport ==
    reportRejected => reportKind = "none"

ReleaseUsesHeldMachine ==
    lastReleaseIncarnation = 0 \/ lastReleaseIncarnation \notin retired

====
