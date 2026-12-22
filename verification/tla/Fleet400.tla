---- MODULE Fleet400 ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS Auto1, Auto2, SolWork, Owner1, Owner2, OwnerSol,
          R1, R2, NoReplica, GlobalCap, ResourceBudget, Ratio,
          InitialObservedAuto, MaxObservedAuto, MaxGeneration,
          MaxInventoryGeneration, MaxReserveActions

ASSUME
    /\ Auto1 # Auto2 /\ Auto1 # SolWork /\ Auto2 # SolWork
    /\ Owner1 # OwnerSol
    /\ R1 # R2 /\ NoReplica \notin {R1, R2}
    /\ GlobalCap >= 3 /\ ResourceBudget >= 3 /\ Ratio >= 1
    /\ MaxObservedAuto >= InitialObservedAuto
    /\ MaxGeneration >= 2 /\ MaxInventoryGeneration >= 1
    /\ MaxReserveActions >= 1

VARIABLES rowState, generation, caller, leaseLive, observedAuto,
          intakePaused, inventoryGeneration, reconciledGeneration,
          absentEvidence, admissionRecorded, admissionAuto, admissionSol,
          reserveActions, concurrentSeen, duplicateRejected,
          pausedPromotionSeen, recoverySeen, staleGenerationSeen,
          attritionSeen, staleInventorySeen, solPromotedSeen
vars == <<rowState, generation, caller, leaseLive, observedAuto,
          intakePaused, inventoryGeneration, reconciledGeneration,
          absentEvidence, admissionRecorded, admissionAuto, admissionSol,
          reserveActions, concurrentSeen, duplicateRejected,
          pausedPromotionSeen, recoverySeen, staleGenerationSeen,
          attritionSeen, staleInventorySeen, solPromotedSeen>>

Work == {Auto1, Auto2, SolWork}
AutoWork == {Auto1, Auto2}
Replicas == {R1, R2}
OwnerOf(work) == CASE work = Auto1 -> Owner1 [] work = Auto2 -> Owner2 [] work = SolWork -> OwnerSol
Charge(w) == IF w = Auto2 THEN 2 ELSE 1
NoRow == "None"
Reserved == "Reserved"
Running == "Running"
Completed == "Completed"
Cancelled == "Cancelled"
Expired == "Expired"
RowStates == {NoRow, Reserved, Running, Completed, Cancelled, Expired}
Active(w, states) == states[w] \in {Reserved, Running}
ActiveWorks == {w \in Work : Active(w, rowState)}
ActiveSol == Cardinality({w \in {SolWork} : Active(w, rowState)})
AutoRunning == observedAuto + Cardinality({w \in AutoWork : rowState[w] = Running})
UsedSlots == observedAuto + Cardinality(ActiveWorks)
RECURSIVE SumCharge(_)
SumCharge(ws) ==
    IF ws = {}
    THEN 0
    ELSE LET w == CHOOSE x \in ws : TRUE
         IN Charge(w) + SumCharge(ws \ {w})
UsedResources == SumCharge(ActiveWorks)
NoDuplicateOwner(work) == \A other \in ActiveWorks : other = work \/ OwnerOf(other) # OwnerOf(work)


Init ==
    /\ rowState = [w \in Work |-> NoRow]
    /\ generation = [w \in Work |-> 0]
    /\ caller = [w \in Work |-> NoReplica]
    /\ leaseLive = [w \in Work |-> FALSE]
    /\ observedAuto = InitialObservedAuto
    /\ intakePaused = FALSE
    /\ inventoryGeneration = 0
    /\ reconciledGeneration = 0
    /\ absentEvidence = [w \in Work |-> FALSE]
    /\ admissionRecorded = [w \in Work |-> FALSE]
    /\ admissionAuto = [w \in Work |-> 0]
    /\ admissionSol = [w \in Work |-> 0]
    /\ reserveActions = 0
    /\ concurrentSeen = FALSE
    /\ duplicateRejected = FALSE
    /\ pausedPromotionSeen = FALSE
    /\ recoverySeen = FALSE
    /\ staleGenerationSeen = FALSE
    /\ attritionSeen = FALSE
    /\ staleInventorySeen = FALSE
    /\ solPromotedSeen = FALSE

Reserve(replica, work) ==
    /\ replica \in Replicas /\ work \in Work
    /\ rowState[work] \in {NoRow, Expired}
    /\ NoDuplicateOwner(work)
    /\ generation[work] < MaxGeneration
    /\ ~intakePaused
    /\ reserveActions < MaxReserveActions
    /\ UsedSlots < GlobalCap
    /\ UsedResources + Charge(work) <= ResourceBudget
    /\ (work # SolWork \/ ActiveSol + 1 <= AutoRunning \div Ratio)
    /\ rowState' = [rowState EXCEPT ![work] = Reserved]
    /\ generation' = [generation EXCEPT ![work] = @ + 1]
    /\ caller' = [caller EXCEPT ![work] = replica]
    /\ leaseLive' = [leaseLive EXCEPT ![work] = TRUE]
    /\ absentEvidence' = [absentEvidence EXCEPT ![work] = FALSE]
    /\ admissionRecorded' = [admissionRecorded EXCEPT ![work] = IF work = SolWork THEN TRUE ELSE @]
    /\ admissionAuto' = [admissionAuto EXCEPT ![work] = IF work = SolWork THEN AutoRunning ELSE @]
    /\ admissionSol' = [admissionSol EXCEPT ![work] = IF work = SolWork THEN ActiveSol + 1 ELSE @]
    /\ reserveActions' = reserveActions + 1
    /\ recoverySeen' = IF rowState[work] = Expired THEN TRUE ELSE recoverySeen
    /\ concurrentSeen' = IF (\E other \in ActiveWorks : caller[other] # replica) THEN TRUE ELSE concurrentSeen
    /\ UNCHANGED <<observedAuto, intakePaused, inventoryGeneration,
                    reconciledGeneration, duplicateRejected, pausedPromotionSeen,
                    staleGenerationSeen, attritionSeen, staleInventorySeen,
                    solPromotedSeen>>
ReserveBy(replica) == \E work \in Work : Reserve(replica, work)
ReserveAny == ReserveBy(R1) \/ ReserveBy(R2)

Promote(replica, work, fence) ==
    /\ replica \in Replicas /\ work \in Work
    /\ fence = generation[work] /\ caller[work] = replica
    /\ rowState[work] = Reserved /\ leaseLive[work]
    /\ NoDuplicateOwner(work)
    /\ (work # SolWork \/ ActiveSol <= AutoRunning \div Ratio)
    /\ rowState' = [rowState EXCEPT ![work] = Running]
    /\ admissionRecorded' = admissionRecorded
    /\ admissionAuto' = admissionAuto
    /\ admissionSol' = admissionSol
    /\ pausedPromotionSeen' = IF intakePaused THEN TRUE ELSE pausedPromotionSeen
    /\ solPromotedSeen' = solPromotedSeen \/ (work = SolWork)
    /\ UNCHANGED <<generation, caller, leaseLive, observedAuto, intakePaused,
                    inventoryGeneration, reconciledGeneration, absentEvidence,
                    reserveActions, concurrentSeen, duplicateRejected,
                    recoverySeen, staleGenerationSeen, attritionSeen,
                    staleInventorySeen, solPromotedSeen>>
PromoteAny == \E replica \in Replicas, work \in Work, fence \in 1..MaxGeneration : Promote(replica, work, fence)

DuplicateOwnerAttempt(replica, work) ==
    /\ replica \in Replicas /\ work \in Work
    /\ ~Active(work, rowState) /\ caller[work] = NoReplica
    /\ \E other \in ActiveWorks:
         /\ OwnerOf(other) = OwnerOf(work)
         /\ caller[other] # replica
    /\ duplicateRejected' = TRUE
    /\ UNCHANGED <<rowState, generation, caller, leaseLive, observedAuto,
                    intakePaused, inventoryGeneration, reconciledGeneration,
                    absentEvidence, admissionRecorded, admissionAuto,
                    admissionSol, reserveActions, concurrentSeen,
                    pausedPromotionSeen, recoverySeen, staleGenerationSeen,
                    attritionSeen, staleInventorySeen, solPromotedSeen>>
DuplicateAttemptAny == \E replica \in Replicas, work \in Work : DuplicateOwnerAttempt(replica, work)

StalePromotionAttempt(replica, work, fence) ==
    /\ replica \in Replicas /\ work \in Work
    /\ rowState[work] = Reserved /\ caller[work] = replica
    /\ fence < generation[work] /\ fence \in 1..MaxGeneration
    /\ staleGenerationSeen' = TRUE
    /\ UNCHANGED <<rowState, generation, caller, leaseLive, observedAuto,
                    intakePaused, inventoryGeneration, reconciledGeneration,
                    absentEvidence, admissionRecorded, admissionAuto,
                    admissionSol, reserveActions, concurrentSeen,
                    duplicateRejected, pausedPromotionSeen, recoverySeen,
                    attritionSeen, staleInventorySeen, solPromotedSeen>>
StaleAttemptAny == \E replica \in Replicas, work \in Work, fence \in 1..MaxGeneration : StalePromotionAttempt(replica, work, fence)

PauseIntake ==
    /\ ~intakePaused
    /\ intakePaused' = TRUE
    /\ UNCHANGED <<rowState, generation, caller, leaseLive, observedAuto,
                    inventoryGeneration, reconciledGeneration, absentEvidence,
                    admissionRecorded, admissionAuto, admissionSol, reserveActions,
                    concurrentSeen, duplicateRejected, pausedPromotionSeen,
                    recoverySeen, staleGenerationSeen, attritionSeen,
                    staleInventorySeen, solPromotedSeen>>
UnpauseIntake ==
    /\ intakePaused
    /\ intakePaused' = FALSE
    /\ UNCHANGED <<rowState, generation, caller, leaseLive, observedAuto,
                    inventoryGeneration, reconciledGeneration, absentEvidence,
                    admissionRecorded, admissionAuto, admissionSol, reserveActions,
                    concurrentSeen, duplicateRejected, pausedPromotionSeen,
                    recoverySeen, staleGenerationSeen, attritionSeen,
                    staleInventorySeen, solPromotedSeen>>

ExpireReservation(work) ==
    /\ work \in Work
    /\ rowState[work] = Reserved /\ leaseLive[work]
    /\ rowState' = [rowState EXCEPT ![work] = Expired]
    /\ leaseLive' = [leaseLive EXCEPT ![work] = FALSE]
    /\ UNCHANGED <<generation, caller, observedAuto, intakePaused,
                    inventoryGeneration, reconciledGeneration, absentEvidence,
                    admissionRecorded, admissionAuto, admissionSol, reserveActions,
                    concurrentSeen, duplicateRejected, pausedPromotionSeen,
                    recoverySeen, staleGenerationSeen, attritionSeen,
                    staleInventorySeen, solPromotedSeen>>
ExpireAny == \E work \in Work : ExpireReservation(work)
ReclaimExpired(replica, work) == /\ rowState[work] = Expired /\ Reserve(replica, work)
ReclaimAny == \E replica \in Replicas, work \in Work : ReclaimExpired(replica, work)
RenewReservation(replica, work, fence) ==
    /\ replica \in Replicas /\ work \in Work
    /\ rowState[work] = Reserved /\ caller[work] = replica
    /\ generation[work] = fence /\ leaseLive[work]
    /\ UNCHANGED vars

ObserveInventory(count, version) ==
    /\ count \in 0..MaxObservedAuto
    /\ version \in (inventoryGeneration + 1)..MaxInventoryGeneration
    /\ observedAuto' = count
    /\ inventoryGeneration' = version
    /\ absentEvidence' = [w \in Work |-> IF w \in AutoWork /\ rowState[w] = Running /\ count < observedAuto THEN TRUE ELSE FALSE]
    /\ UNCHANGED <<rowState, generation, caller, leaseLive, intakePaused,
                    reconciledGeneration, admissionRecorded, admissionAuto,
                    admissionSol, reserveActions, concurrentSeen,
                    duplicateRejected, pausedPromotionSeen, recoverySeen,
                    staleGenerationSeen, attritionSeen, staleInventorySeen,
                    solPromotedSeen>>
ObserveAnyInventory == \E count \in 0..MaxObservedAuto, version \in (inventoryGeneration + 1)..MaxInventoryGeneration : ObserveInventory(count, version)
RejectStaleInventory(version) ==
    /\ version \in 1..MaxInventoryGeneration /\ version < inventoryGeneration
    /\ staleInventorySeen' = TRUE
    /\ UNCHANGED <<rowState, generation, caller, leaseLive, observedAuto,
                    intakePaused, inventoryGeneration, reconciledGeneration,
                    absentEvidence, admissionRecorded, admissionAuto,
                    admissionSol, reserveActions, concurrentSeen,
                    duplicateRejected, pausedPromotionSeen, recoverySeen,
                    staleGenerationSeen, attritionSeen, solPromotedSeen>>
RejectStaleInventoryAny == \E version \in 1..MaxInventoryGeneration : RejectStaleInventory(version)
ReconcileWorkerAbsence(work, version) ==
    /\ work \in AutoWork /\ version = inventoryGeneration
    /\ version > reconciledGeneration /\ absentEvidence[work]
    /\ rowState[work] = Running
    /\ rowState' = [rowState EXCEPT ![work] = Expired]
    /\ leaseLive' = [leaseLive EXCEPT ![work] = FALSE]
    /\ reconciledGeneration' = version
    /\ attritionSeen' = TRUE
    /\ UNCHANGED <<generation, caller, observedAuto, intakePaused,
                    inventoryGeneration, absentEvidence, admissionRecorded,
                    admissionAuto, admissionSol, reserveActions,
                    concurrentSeen, duplicateRejected, pausedPromotionSeen,
                    recoverySeen, staleGenerationSeen, staleInventorySeen,
                    solPromotedSeen>>
ReconcileAnyAbsence == \E work \in AutoWork, version \in 1..MaxInventoryGeneration : ReconcileWorkerAbsence(work, version)
CompleteWorker(work, fence) ==
    /\ work \in Work /\ fence = generation[work]
    /\ rowState[work] = Running /\ leaseLive[work]
    /\ rowState' = [rowState EXCEPT ![work] = Completed]
    /\ leaseLive' = [leaseLive EXCEPT ![work] = FALSE]
    /\ UNCHANGED <<generation, caller, observedAuto, intakePaused,
                    inventoryGeneration, reconciledGeneration, absentEvidence,
                    admissionRecorded, admissionAuto, admissionSol, reserveActions,
                    concurrentSeen, duplicateRejected, pausedPromotionSeen,
                    recoverySeen, staleGenerationSeen, attritionSeen,
                    staleInventorySeen, solPromotedSeen>>
CompleteAny == \E work \in Work, fence \in 1..MaxGeneration : CompleteWorker(work, fence)

Next == ReserveAny \/ PromoteAny \/ ReclaimAny \/ ExpireAny \/ PauseIntake
        \/ UnpauseIntake \/ ObserveAnyInventory \/ ReconcileAnyAbsence
        \/ CompleteAny \/ RejectStaleInventoryAny
        \/ StaleAttemptAny
        \/ DuplicateAttemptAny \/ RenewReservation(R1, Auto1, 1)
        \/ RenewReservation(R2, Auto1, 1)
        \/ RenewReservation(R1, Auto2, 1) \/ RenewReservation(R2, Auto2, 1)
        \/ RenewReservation(R1, SolWork, 1) \/ RenewReservation(R2, SolWork, 1)

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ rowState \in [Work -> RowStates]
    /\ generation \in [Work -> 0..MaxGeneration]
    /\ caller \in [Work -> (Replicas \cup {NoReplica})]
    /\ leaseLive \in [Work -> BOOLEAN]
    /\ observedAuto \in 0..MaxObservedAuto
    /\ intakePaused \in BOOLEAN
    /\ inventoryGeneration \in 0..MaxInventoryGeneration
    /\ reconciledGeneration \in 0..MaxInventoryGeneration
    /\ absentEvidence \in [Work -> BOOLEAN]
    /\ admissionRecorded \in [Work -> BOOLEAN]
    /\ admissionAuto \in [Work -> 0..(MaxObservedAuto + Cardinality(AutoWork))]
    /\ admissionSol \in [Work -> 0..1]
    /\ reserveActions \in 0..MaxReserveActions
    /\ concurrentSeen \in BOOLEAN
    /\ duplicateRejected \in BOOLEAN
    /\ pausedPromotionSeen \in BOOLEAN
    /\ recoverySeen \in BOOLEAN
    /\ staleGenerationSeen \in BOOLEAN
    /\ attritionSeen \in BOOLEAN
    /\ staleInventorySeen \in BOOLEAN
    /\ solPromotedSeen \in BOOLEAN

ProtocolInvariant ==
    /\ UsedSlots <= GlobalCap
    /\ UsedResources <= ResourceBudget
    /\ \A w \in Work: rowState[w] = Running => generation[w] > 0 /\ leaseLive[w]
    /\ \A w \in Work: rowState[w] \in {Completed, Cancelled} => ~leaseLive[w]
    /\ \A w \in Work: rowState[w] = Reserved => leaseLive[w]
    /\ \A w \in Work: generation[w] >= 1 => caller[w] \in Replicas
    /\ reconciledGeneration <= inventoryGeneration
    /\ \A w \in AutoWork: absentEvidence[w] => rowState[w] = Running \/ rowState[w] = Expired \/ rowState[w] = Completed
    /\ \A w \in Work: admissionRecorded[w] => admissionSol[w] <= admissionAuto[w] \div Ratio

ReservationUniqueness ==
    /\ \A w \in ActiveWorks: caller[w] \in Replicas
    /\ \A w \in ActiveWorks: NoDuplicateOwner(w)
GenerationMonotonic == [][\A w \in Work: generation'[w] >= generation[w]]_vars
SolAdmissionsRemainValid == []ProtocolInvariant
NoReserveWhilePaused == [][intakePaused => reserveActions' = reserveActions]_vars


NoConcurrentReservationWitness == ~concurrentSeen
NoDuplicateOwnerWitness == ~duplicateRejected
NoPausedPromotionWitness == ~pausedPromotionSeen
NoExpiredRecoveryWitness == ~recoverySeen
NoStalePromotionWitness == ~staleGenerationSeen
NoAttritionReconciliationWitness == ~attritionSeen
NoStaleInventoryRejectionWitness == ~staleInventorySeen
NoSolPromotionWitness == ~solPromotedSeen

SafetySpec == Spec
FairSpec == Spec
    /\ SF_vars(ReserveAny)
    /\ SF_vars(PromoteAny)
    /\ SF_vars(ExpireAny)
    /\ SF_vars(ReclaimAny)
    /\ SF_vars(PauseIntake)
    /\ SF_vars(UnpauseIntake)
    /\ SF_vars(ObserveAnyInventory)
    /\ SF_vars(ReconcileAnyAbsence)
    /\ SF_vars(CompleteAny)
    /\ SF_vars(RejectStaleInventoryAny)
    /\ SF_vars(StaleAttemptAny)
    /\ SF_vars(DuplicateAttemptAny)

\* Refinement: Reserve/Promote/ReclaimExpired abstract serialized durable-ledger
\* reserve, promotion and expired pre-worker-start recovery under the singleton row
\* lock and DB-clock lease fence. rowState/generation/caller/leaseLive map to the
\* durable row state, fencing generation, owner/replica identity and live lease.
\* observedAuto is the canonical observed running-Auto count; Auto reservations
\* never enter the ratio numerator, while all SolLow reservations consume capacity.
\* PauseIntake gates only Reserve; promotion and renewal remain allowed. Inventory
\* observations are versioned; only current, authoritative absence evidence releases
\* a Running worker. Running lease timeout alone is deliberately not a release action.
\* Scalar resource charges and finite work/owner identities abstract the production
\* resource vector and unique active-work/owner constraints; this is not Rust/SQL proof.
====
