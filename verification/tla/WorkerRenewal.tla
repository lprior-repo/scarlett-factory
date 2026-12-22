---- MODULE WorkerRenewal ----
EXTENDS Naturals, Integers, FiniteSets, TLC

CONSTANTS StartAt, InitialLeaseExpiry, LeaseWindow, AuthorizationWindow,
          MaxClock, MaxGeneration, UsePreLockClock

ASSUME
    /\ StartAt = 0
    /\ InitialLeaseExpiry > StartAt
    /\ LeaseWindow > 0
    /\ AuthorizationWindow >= LeaseWindow
    /\ InitialLeaseExpiry <= StartAt + AuthorizationWindow
    /\ MaxClock > StartAt + AuthorizationWindow
    /\ MaxGeneration >= 2

Workers == {"worker-a", "worker-b"}
Providers == {"provider-a", "provider-b"}
Reservations == {"reservation-a", "reservation-b"}
Owners == {"owner-a", "owner-b"}
WorkItems == {"work-a", "work-b"}
Repositories == {"repo-a", "repo-b"}
Generations == 1..MaxGeneration
Statuses == {"running", "revoked"}
RequestStages == {"idle", "waiting", "locked", "done"}
Results == {"none", "accepted", "rejected"}
NoIdentity == "none"

VARIABLES clock, generation, worker, provider, reservation, owner, work,
          repository, status, startedAt, authorizationDeadline, leaseExpiry, requestStage,
          requestGeneration, requestWorker, requestProvider,
          requestReservation, requestOwner, requestWork, requestRepository,
          requestDeadline, preLockClock, result, acceptedAt,
          leaseBeforeDecision, statusAtDecision

vars == <<clock, generation, worker, provider, reservation, owner, work,
          repository, status, startedAt, authorizationDeadline, leaseExpiry, requestStage,
          requestGeneration, requestWorker, requestProvider,
          requestReservation, requestOwner, requestWork, requestRepository,
          requestDeadline, preLockClock, result, acceptedAt,
          leaseBeforeDecision, statusAtDecision>>

InitialLease == InitialLeaseExpiry
Minimum(left, right) == IF left <= right THEN left ELSE right

Init ==
    /\ clock = StartAt
    /\ generation = 1
    /\ worker = "worker-a"
    /\ provider = "provider-a"
    /\ reservation = "reservation-a"
    /\ owner = "owner-a"
    /\ work = "work-a"
    /\ repository = "repo-a"
    /\ status = "running"
    /\ startedAt = StartAt
    /\ authorizationDeadline = StartAt + AuthorizationWindow
    /\ leaseExpiry = InitialLease
    /\ requestStage = "idle"
    /\ requestGeneration = 0
    /\ requestWorker = NoIdentity
    /\ requestProvider = NoIdentity
    /\ requestReservation = NoIdentity
    /\ requestOwner = NoIdentity
    /\ requestWork = NoIdentity
    /\ requestRepository = NoIdentity
    /\ requestDeadline = -1
    /\ preLockClock = -1
    /\ result = "none"
    /\ acceptedAt = -1
    /\ leaseBeforeDecision = -1
    /\ statusAtDecision = "none"

RequestRenewal ==
    /\ requestStage = "idle"
    /\ \E reqGen \in Generations,
         reqWorker \in Workers,
         reqProvider \in Providers,
         reqReservation \in Reservations,
         reqOwner \in Owners,
         reqWork \in WorkItems,
         reqRepository \in Repositories:
          /\ requestStage' = "waiting"
          /\ requestGeneration' = reqGen
          /\ requestWorker' = reqWorker
          /\ requestProvider' = reqProvider
          /\ requestReservation' = reqReservation
          /\ requestOwner' = reqOwner
          /\ requestWork' = reqWork
          /\ requestRepository' = reqRepository
          /\ requestDeadline' = authorizationDeadline
          /\ preLockClock' = clock
          /\ result' = "none"
          /\ UNCHANGED <<clock, generation, worker, provider, reservation,
                          owner, work, repository, status, startedAt,
                          authorizationDeadline, leaseExpiry, acceptedAt, leaseBeforeDecision,
                          statusAtDecision>>

AdvanceDbClockWhileWaiting ==
    /\ requestStage = "waiting"
    /\ clock < MaxClock
    /\ clock' = clock + 1
    /\ UNCHANGED <<generation, worker, provider, reservation, owner, work,
                    repository, status, startedAt, authorizationDeadline,
                    leaseExpiry, requestStage,
                    requestGeneration, requestWorker, requestProvider,
                    requestReservation, requestOwner, requestWork,
                    requestRepository, requestDeadline, preLockClock, result,
                    acceptedAt, leaseBeforeDecision, statusAtDecision>>

RevokeWhileWaiting ==
    /\ requestStage = "waiting"
    /\ status = "running"
    /\ status' = "revoked"
    /\ UNCHANGED <<clock, generation, worker, provider, reservation, owner,
                    work, repository, startedAt, authorizationDeadline,
                    leaseExpiry, requestStage,
                    requestGeneration, requestWorker, requestProvider,
                    requestReservation, requestOwner, requestWork,
                    requestRepository, requestDeadline, preLockClock, result,
                    acceptedAt, leaseBeforeDecision, statusAtDecision>>

ReplaceWhileWaiting ==
    /\ requestStage = "waiting"
    /\ generation < MaxGeneration
    /\ generation' = generation + 1
    /\ worker' = "worker-b"
    /\ provider' = "provider-b"
    /\ reservation' = "reservation-b"
    /\ owner' = "owner-b"
    /\ work' = "work-b"
    /\ repository' = "repo-b"
    /\ status' = "running"
    /\ startedAt' = clock
    /\ authorizationDeadline' = clock + AuthorizationWindow
    /\ leaseExpiry' = clock + LeaseWindow
    /\ UNCHANGED <<clock, startedAt, requestStage,
                    requestGeneration, requestWorker, requestProvider,
                    requestReservation, requestOwner, requestWork,
                    requestRepository, requestDeadline, preLockClock, result,
                    acceptedAt, leaseBeforeDecision, statusAtDecision>>

AcquireRowLock ==
    /\ requestStage = "waiting"
    /\ requestStage' = "locked"
    /\ UNCHANGED <<clock, generation, worker, provider, reservation, owner,
                    work, repository, status, startedAt, authorizationDeadline,
                    leaseExpiry, requestGeneration, requestWorker, requestProvider,
                    requestReservation, requestOwner, requestWork,
                    requestRepository, requestDeadline, preLockClock, result,
                    acceptedAt, leaseBeforeDecision, statusAtDecision>>

DecisionClock == IF UsePreLockClock THEN preLockClock ELSE clock
FenceMatches ==
    /\ requestGeneration = generation
    /\ requestWorker = worker
    /\ requestProvider = provider
    /\ requestReservation = reservation
    /\ requestOwner = owner
    /\ requestWork = work
    /\ requestRepository = repository
AuthorizationValid ==
    /\ requestDeadline > DecisionClock
    /\ requestDeadline = authorizationDeadline
    /\ authorizationDeadline <= startedAt + AuthorizationWindow
LeaseValid ==
    /\ status = "running"
    /\ leaseExpiry > DecisionClock
    /\ leaseExpiry <= requestDeadline
NewLeaseExpiry ==
    LET proposed ==
        IF UsePreLockClock
        THEN preLockClock + LeaseWindow
        ELSE clock + LeaseWindow
    IN IF leaseExpiry >= Minimum(proposed, requestDeadline)
       THEN leaseExpiry
       ELSE Minimum(proposed, requestDeadline)

FinalizeRenewal ==
    /\ requestStage = "locked"
    /\ IF FenceMatches /\ AuthorizationValid /\ LeaseValid
       THEN
          /\ result' = "accepted"
          /\ acceptedAt' = clock
          /\ leaseBeforeDecision' = leaseExpiry
          /\ statusAtDecision' = status
          /\ leaseExpiry' = NewLeaseExpiry
       ELSE
          /\ result' = "rejected"
          /\ acceptedAt' = -1
          /\ leaseBeforeDecision' = leaseExpiry
          /\ statusAtDecision' = status
          /\ UNCHANGED leaseExpiry
    /\ requestStage' = "done"
    /\ UNCHANGED <<clock, generation, worker, provider, reservation, owner,
                    work, repository, status, startedAt, authorizationDeadline,
                    requestGeneration,
                    requestWorker, requestProvider, requestReservation,
                    requestOwner, requestWork, requestRepository,
                    requestDeadline, preLockClock>>

DoneStutter ==
    /\ requestStage = "done"
    /\ UNCHANGED vars

Next == RequestRenewal \/ AdvanceDbClockWhileWaiting \/ RevokeWhileWaiting
       \/ ReplaceWhileWaiting \/ AcquireRowLock \/ FinalizeRenewal \/ DoneStutter

SafetySpec == Init /\ [][Next]_vars
LiveSpec == SafetySpec /\ WF_vars(AcquireRowLock) /\ WF_vars(FinalizeRenewal)

TypeOK ==
    /\ clock \in StartAt..MaxClock
    /\ generation \in Generations
    /\ worker \in Workers
    /\ provider \in Providers
    /\ reservation \in Reservations
    /\ owner \in Owners
    /\ work \in WorkItems
    /\ repository \in Repositories
    /\ status \in Statuses
    /\ startedAt \in StartAt..MaxClock
    /\ authorizationDeadline \in (StartAt + AuthorizationWindow)..(MaxClock + AuthorizationWindow)
    /\ authorizationDeadline = startedAt + AuthorizationWindow
    /\ leaseExpiry \in StartAt..(MaxClock + AuthorizationWindow)
    /\ requestStage \in RequestStages
    /\ requestGeneration \in {0} \cup Generations
    /\ requestWorker \in Workers \cup {NoIdentity}
    /\ requestProvider \in Providers \cup {NoIdentity}
    /\ requestReservation \in Reservations \cup {NoIdentity}
    /\ requestOwner \in Owners \cup {NoIdentity}
    /\ requestWork \in WorkItems \cup {NoIdentity}
    /\ requestRepository \in Repositories \cup {NoIdentity}
    /\ requestDeadline \in {-1} \cup ((StartAt + AuthorizationWindow)..(MaxClock + AuthorizationWindow))
    /\ preLockClock \in {-1} \cup StartAt..MaxClock
    /\ result \in Results
    /\ acceptedAt \in {-1} \cup StartAt..MaxClock
    /\ leaseBeforeDecision \in {-1} \cup StartAt..(MaxClock + AuthorizationWindow)
    /\ statusAtDecision \in Statuses \cup {"none"}

FreshClockAndLeaseAtLinearization ==
    result = "accepted" =>
        /\ acceptedAt = clock
        /\ statusAtDecision = "running"
        /\ leaseBeforeDecision > acceptedAt
        /\ requestDeadline > acceptedAt
        /\ requestDeadline = authorizationDeadline
        /\ authorizationDeadline <= startedAt + AuthorizationWindow
        /\ leaseExpiry > acceptedAt
        /\ leaseExpiry <= requestDeadline

AcceptedFenceMatchesCurrentRow ==
    result = "accepted" => FenceMatches

AcceptedLeaseExtensionIsMonotone ==
    result = "accepted" => leaseExpiry >= leaseBeforeDecision

LeaseWithinAuthorizationDeadline ==
    status = "running" => leaseExpiry <= authorizationDeadline

RejectedRenewalDoesNotExtendLease ==
    result = "rejected" => leaseExpiry = leaseBeforeDecision

RenewalEventuallyResolves ==
    requestStage = "waiting" ~> requestStage = "done"

Spec == LiveSpec
====
