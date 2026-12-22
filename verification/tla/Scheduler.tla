---- MODULE Scheduler ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS A, B, C, W1, W2, GoodTree, BadTree,
          NoWorker, NoTree, CreditCapacity, MaxGeneration

ASSUME
    /\ A # B /\ A # C /\ B # C
    /\ W1 # W2
    /\ GoodTree # BadTree
    /\ NoWorker \notin {W1, W2}
    /\ NoTree \notin {GoodTree, BadTree}
    /\ CreditCapacity >= 2
    /\ MaxGeneration >= 2

Tasks == {A, B, C}
Workers == {W1, W2}
TreeIds == {GoodTree, BadTree}
ExpectedTree == GoodTree
Prereqs(t) == IF t = C THEN {A, B} ELSE {}
TaskCost(t) == IF t = C THEN 2 ELSE 1

Waiting == "Waiting"
Ready == "Ready"
Running == "Running"
Verifying == "Verifying"
Verified == "Verified"
Published == "Published"
Failed == "Failed"
Phases == {Waiting, Ready, Running, Verifying, Verified, Published, Failed}
ActivePhases == {Running, Verifying, Verified}
TerminalPhases == {Published, Failed}

VARIABLES phase, remainingDeps, generation, owner, workerUp, credits,
          completionGen, completionTree, completionValid,
          candidateTree, candidateValid, verified, verifiedGen, verifiedTree,
          writes, writeGen

vars == <<phase, remainingDeps, generation, owner, workerUp, credits,
          completionGen, completionTree, completionValid,
          candidateTree, candidateValid, verified, verifiedGen, verifiedTree,
          writes, writeGen>>

RECURSIVE SumCost(_)
SumCost(ts) ==
    IF ts = {}
    THEN 0
    ELSE LET t == CHOOSE x \in ts: TRUE
         IN TaskCost(t) + SumCost(ts \ {t})

ActiveTasks == {t \in Tasks: phase[t] \in ActivePhases}
PublishedTasks == {t \in Tasks: phase[t] = Published}
FreeWorkers == {w \in workerUp: \A t \in Tasks: owner[t] # w}

Init ==
    /\ phase = [t \in Tasks |-> IF Prereqs(t) = {} THEN Ready ELSE Waiting]
    /\ remainingDeps = [t \in Tasks |-> Cardinality(Prereqs(t))]
    /\ generation = [t \in Tasks |-> 0]
    /\ owner = [t \in Tasks |-> NoWorker]
    /\ workerUp = Workers
    /\ credits = CreditCapacity
    /\ completionGen = [t \in Tasks |-> 0]
    /\ completionTree = [t \in Tasks |-> NoTree]
    /\ completionValid = [t \in Tasks |-> FALSE]
    /\ candidateTree = [t \in Tasks |-> NoTree]
    /\ candidateValid = [t \in Tasks |-> FALSE]
    /\ verified = [t \in Tasks |-> FALSE]
    /\ verifiedGen = [t \in Tasks |-> 0]
    /\ verifiedTree = [t \in Tasks |-> NoTree]
    /\ writes = [t \in Tasks |-> 0]
    /\ writeGen = [t \in Tasks |-> 0]

\* Select a nonempty batch of ready tasks and injectively assign available,
\* preallocated worker slots. Credit and slot capacity bound the whole batch;
\* every task receives a strictly newer per-task generation fence.
ClaimBatch ==
    \E selected \in SUBSET Tasks:
        /\ selected # {}
        /\ \A t \in selected:
             /\ phase[t] = Ready
             /\ remainingDeps[t] = 0
             /\ generation[t] < MaxGeneration
        /\ Cardinality(selected) <= Cardinality(FreeWorkers)
        /\ SumCost(selected) <= credits
        /\ \E assignment \in [selected -> FreeWorkers]:
             /\ \A t, u \in selected: t # u => assignment[t] # assignment[u]
             /\ phase' = [t \in Tasks |-> IF t \in selected THEN Running ELSE phase[t]]
             /\ generation' =
                  [t \in Tasks |-> IF t \in selected THEN generation[t] + 1 ELSE generation[t]]
             /\ owner' =
                  [t \in Tasks |-> IF t \in selected THEN assignment[t] ELSE owner[t]]
             /\ credits' = credits - SumCost(selected)
             /\ candidateTree' = [t \in Tasks |-> IF t \in selected THEN NoTree ELSE candidateTree[t]]
             /\ candidateValid' = [t \in Tasks |-> IF t \in selected THEN FALSE ELSE candidateValid[t]]
             /\ verified' = [t \in Tasks |-> IF t \in selected THEN FALSE ELSE verified[t]]
             /\ verifiedGen' = [t \in Tasks |-> IF t \in selected THEN 0 ELSE verifiedGen[t]]
             /\ verifiedTree' = [t \in Tasks |-> IF t \in selected THEN NoTree ELSE verifiedTree[t]]
             /\ UNCHANGED <<remainingDeps, workerUp, completionGen,
                             completionTree, completionValid, writes, writeGen>>

\* A worker emits possibly invalid content or the wrong tree. Enqueueing a
\* result does not write an artifact; that happens only after the fence check.
QueueCompletion ==
    \E t \in Tasks, tree \in TreeIds, contentValid \in BOOLEAN:
        /\ phase[t] = Running
        /\ owner[t] \in workerUp
        /\ completionGen[t] = 0
        /\ completionGen' = [completionGen EXCEPT ![t] = generation[t]]
        /\ completionTree' = [completionTree EXCEPT ![t] = tree]
        /\ completionValid' = [completionValid EXCEPT ![t] = contentValid]
        /\ UNCHANGED <<phase, remainingDeps, generation, owner, workerUp, credits,
                        candidateTree, candidateValid, verified, verifiedGen,
                        verifiedTree, writes, writeGen>>

\* Check current lease generation before any output write. Stale or inactive
\* completion messages can only be discarded, with writes left unchanged.
AcceptCompletion ==
    \E t \in Tasks:
        /\ phase[t] = Running
        /\ owner[t] \in workerUp
        /\ completionGen[t] # 0
        /\ completionGen[t] = generation[t]
        /\ completionTree[t] \in TreeIds
        /\ writes[t] < MaxGeneration
        /\ phase' = [phase EXCEPT ![t] = Verifying]
        /\ completionGen' = [completionGen EXCEPT ![t] = 0]
        /\ completionTree' = [completionTree EXCEPT ![t] = NoTree]
        /\ completionValid' = [completionValid EXCEPT ![t] = FALSE]
        /\ candidateTree' = [candidateTree EXCEPT ![t] = completionTree[t]]
        /\ candidateValid' = [candidateValid EXCEPT ![t] = completionValid[t]]
        /\ writes' = [writes EXCEPT ![t] = @ + 1]
        /\ writeGen' = [writeGen EXCEPT ![t] = completionGen[t]]
        /\ UNCHANGED <<remainingDeps, generation, owner, workerUp, credits,
                        verified, verifiedGen, verifiedTree>>

DropStaleCompletion ==
    \E t \in Tasks:
        /\ completionGen[t] # 0
        /\ completionGen[t] < generation[t]
        /\ completionGen' = [completionGen EXCEPT ![t] = 0]
        /\ completionTree' = [completionTree EXCEPT ![t] = NoTree]
        /\ completionValid' = [completionValid EXCEPT ![t] = FALSE]
        /\ UNCHANGED <<phase, remainingDeps, generation, owner, workerUp, credits,
                        candidateTree, candidateValid, verified, verifiedGen,
                        verifiedTree, writes, writeGen>>

DropInactiveCompletion ==
    \E t \in Tasks:
        /\ completionGen[t] # 0
        /\ phase[t] # Running
        /\ completionGen' = [completionGen EXCEPT ![t] = 0]
        /\ completionTree' = [completionTree EXCEPT ![t] = NoTree]
        /\ completionValid' = [completionValid EXCEPT ![t] = FALSE]
        /\ UNCHANGED <<phase, remainingDeps, generation, owner, workerUp, credits,
                        candidateTree, candidateValid, verified, verifiedGen,
                        verifiedTree, writes, writeGen>>

VerifyMatching ==
    \E t \in Tasks:
        /\ phase[t] = Verifying
        /\ candidateTree[t] = ExpectedTree
        /\ candidateValid[t]
        /\ phase' = [phase EXCEPT ![t] = Verified]
        /\ verified' = [verified EXCEPT ![t] = TRUE]
        /\ verifiedGen' = [verifiedGen EXCEPT ![t] = generation[t]]
        /\ verifiedTree' = [verifiedTree EXCEPT ![t] = candidateTree[t]]
        /\ UNCHANGED <<remainingDeps, generation, owner, workerUp, credits,
                        completionGen, completionTree, completionValid,
                        candidateTree, candidateValid, writes, writeGen>>

\* Timeout/worker crash release the active lease and credits. A retry becomes
\* eligible for a strictly newer generation; exhaustion is terminal failure.
ReleaseLease(t) ==
    /\ phase[t] \in ActivePhases
    /\ phase' = [phase EXCEPT ![t] = IF generation[t] < MaxGeneration THEN Ready ELSE Failed]
    /\ owner' = [owner EXCEPT ![t] = NoWorker]
    /\ credits' = credits + TaskCost(t)
    /\ candidateTree' = [candidateTree EXCEPT ![t] = NoTree]
    /\ candidateValid' = [candidateValid EXCEPT ![t] = FALSE]
    /\ verified' = [verified EXCEPT ![t] = FALSE]
    /\ verifiedGen' = [verifiedGen EXCEPT ![t] = 0]
    /\ verifiedTree' = [verifiedTree EXCEPT ![t] = NoTree]
    /\ UNCHANGED <<remainingDeps, generation, completionGen,
                    completionTree, completionValid, writes, writeGen>>

VerifyReject ==
    \E t \in Tasks:
        /\ phase[t] = Verifying
        /\ \/ ~candidateValid[t]
           \/ candidateTree[t] # ExpectedTree
        /\ ReleaseLease(t)
        /\ workerUp' = workerUp

ExpireLease ==
    \E t \in Tasks:
        /\ ReleaseLease(t)
        /\ workerUp' = workerUp

CrashWorker ==
    \E t \in Tasks, w \in Workers:
        /\ owner[t] = w
        /\ w \in workerUp
        /\ ReleaseLease(t)
        /\ workerUp' = workerUp \ {w}
        /\ \A u \in Tasks: u # t => owner'[u] = owner[u]

RecoverWorker ==
    \E w \in Workers:
        /\ w \notin workerUp
        /\ workerUp' = workerUp \cup {w}
        /\ UNCHANGED <<phase, remainingDeps, generation, owner, credits,
                        completionGen, completionTree, completionValid,
                        candidateTree, candidateValid, verified, verifiedGen,
                        verifiedTree, writes, writeGen>>

ResolveVerification == VerifyMatching \/ VerifyReject

Publish(t) ==
    /\ phase[t] = Verified
    /\ verified[t]
    /\ verifiedGen[t] = generation[t]
    /\ candidateTree[t] = ExpectedTree
    /\ candidateValid[t]
    /\ verifiedTree[t] = candidateTree[t]
    /\ writeGen[t] = generation[t]
    /\ \A d \in Tasks: t \in Prereqs(d) => remainingDeps[d] > 0
    /\ phase' =
         [d \in Tasks |->
             IF d = t THEN Published
             ELSE IF t \in Prereqs(d) /\ remainingDeps[d] = 1
                  THEN Ready
                  ELSE phase[d]]
    /\ remainingDeps' =
         [d \in Tasks |-> IF t \in Prereqs(d) THEN remainingDeps[d] - 1 ELSE remainingDeps[d]]
    /\ owner' = [owner EXCEPT ![t] = NoWorker]
    /\ credits' = credits + TaskCost(t)
    /\ UNCHANGED <<generation, workerUp, completionGen, completionTree,
                    completionValid, candidateTree, candidateValid, verified,
                    verifiedGen, verifiedTree, writes, writeGen>>

PublishAny == \E t \in Tasks: Publish(t)

PropagateFailure ==
    \E t \in Tasks:
        /\ phase[t] = Waiting
        /\ \E p \in Prereqs(t): phase[p] = Failed
        /\ phase' = [phase EXCEPT ![t] = Failed]
        /\ UNCHANGED <<remainingDeps, generation, owner, workerUp, credits,
                        completionGen, completionTree, completionValid,
                        candidateTree, candidateValid, verified, verifiedGen,
                        verifiedTree, writes, writeGen>>

Done ==
    /\ \A t \in Tasks: phase[t] \in TerminalPhases
    /\ \A t \in Tasks: completionGen[t] = 0
    /\ \A t \in Tasks: owner[t] = NoWorker
    /\ credits = CreditCapacity
    /\ ActiveTasks = {}
DoneStutter == /\ Done /\ UNCHANGED vars

Next ==
    ClaimBatch
    \/ QueueCompletion
    \/ AcceptCompletion
    \/ DropStaleCompletion
    \/ DropInactiveCompletion
    \/ ResolveVerification
    \/ ExpireLease
    \/ CrashWorker
    \/ RecoverWorker
    \/ PublishAny
    \/ PropagateFailure
    \/ DoneStutter

Spec == Init /\ [][Next]_vars

\* Expiry/crash are adversarial and need not be fair. A crash action releases
\* one task lease (multi-task process failure is represented as repeated
\* single-task crashes). Recovery and normal worker/verification/publication
\* stages are weakly fair. Reclaims are bounded
\* by MaxGeneration, so repeated failures eventually publish or fail a task.
FairSpec ==
    /\ Spec
    /\ WF_vars(ClaimBatch)
    /\ WF_vars(QueueCompletion)
    /\ WF_vars(AcceptCompletion)
    /\ WF_vars(DropStaleCompletion \/ DropInactiveCompletion)
    /\ WF_vars(ResolveVerification)
    /\ WF_vars(RecoverWorker)
    /\ WF_vars(PublishAny)
    /\ WF_vars(PropagateFailure)

TypeOK ==
    /\ phase \in [Tasks -> Phases]
    /\ remainingDeps \in [Tasks -> 0..Cardinality(Tasks)]
    /\ generation \in [Tasks -> 0..MaxGeneration]
    /\ owner \in [Tasks -> (Workers \cup {NoWorker})]
    /\ workerUp \subseteq Workers
    /\ credits \in 0..CreditCapacity
    /\ completionGen \in [Tasks -> 0..MaxGeneration]
    /\ completionTree \in [Tasks -> (TreeIds \cup {NoTree})]
    /\ completionValid \in [Tasks -> BOOLEAN]
    /\ candidateTree \in [Tasks -> (TreeIds \cup {NoTree})]
    /\ candidateValid \in [Tasks -> BOOLEAN]
    /\ verified \in [Tasks -> BOOLEAN]
    /\ verifiedGen \in [Tasks -> 0..MaxGeneration]
    /\ verifiedTree \in [Tasks -> (TreeIds \cup {NoTree})]
    /\ writes \in [Tasks -> 0..MaxGeneration]
    /\ writeGen \in [Tasks -> 0..MaxGeneration]

DependencyInvariant ==
    /\ \A t \in Tasks:
         remainingDeps[t] = Cardinality(Prereqs(t) \ PublishedTasks)
    /\ \A t \in Tasks:
         /\ (phase[t] = Waiting => remainingDeps[t] > 0)
         /\ (phase[t] = Ready => /\ remainingDeps[t] = 0
                                /\ generation[t] < MaxGeneration)
         /\ (phase[t] \in ActivePhases => remainingDeps[t] = 0)
         /\ (phase[t] = Published => remainingDeps[t] = 0)

CapacityInvariant ==
    /\ credits = CreditCapacity - SumCost(ActiveTasks)
    /\ Cardinality(ActiveTasks) <= Cardinality(Workers)
    /\ Cardinality(ActiveTasks) <= Cardinality(workerUp)

OwnershipInvariant ==
    /\ \A t \in Tasks:
         (phase[t] \in ActivePhases) <=> (owner[t] \in Workers)
    /\ \A t \in Tasks:
         phase[t] \in ActivePhases => owner[t] \in workerUp
    /\ \A t, u \in Tasks:
         (t # u /\ owner[t] \in Workers /\ owner[u] \in Workers)
             => owner[t] # owner[u]

ArtifactInvariant ==
    /\ \A t \in Tasks:
         /\ writes[t] <= generation[t]
         /\ writeGen[t] <= generation[t]
         /\ (writes[t] = 0 <=> writeGen[t] = 0)
         /\ completionGen[t] <= generation[t]
         /\ ((completionGen[t] = 0) <=> (completionTree[t] = NoTree))
         /\ (verified[t] => phase[t] \in {Verified, Published})
         /\ (phase[t] \in {Waiting, Ready, Running} => candidateTree[t] = NoTree)
         /\ (phase[t] \in {Waiting, Ready, Running} => ~candidateValid[t])
         /\ (phase[t] \in {Verifying, Verified, Published} => candidateTree[t] \in TreeIds)
         /\ (phase[t] = Verified => verifiedTree[t] = ExpectedTree)
         /\ (phase[t] = Failed => candidateTree[t] = NoTree)

PublicationInvariant ==
    \A t \in Tasks:
        phase[t] = Published =>
            /\ verified[t]
            /\ verifiedGen[t] = generation[t]
            /\ candidateTree[t] = ExpectedTree
            /\ candidateValid[t]
            /\ verifiedTree[t] = candidateTree[t]
            /\ writeGen[t] = generation[t]

GenerationStep == \A t \in Tasks: generation'[t] >= generation[t]
GenerationMonotonic == [][GenerationStep]_vars
ClaimGenerationStep ==
    ClaimBatch =>
        \A t \in Tasks:
            (phase[t] = Ready /\ phase'[t] = Running)
                => generation'[t] = generation[t] + 1
ClaimGenerationAdvances == [][ClaimGenerationStep]_vars
CompletionWriteStep ==
    AcceptCompletion =>
        \A t \in Tasks:
            writes'[t] # writes[t]
                => /\ phase[t] = Running
                   /\ completionGen[t] = generation[t]
CompletionWritesAreFenced == [][CompletionWriteStep]_vars
StaleDropStep == DropStaleCompletion => writes' = writes
StaleMessagesDoNotWrite == [][StaleDropStep]_vars
EventuallyTerminal == <>Done

\* Runtime refinement map:
\* - phase/remainingDeps/owner/workerUp/credits abstract preallocated scheduler
\*   slots, dependency counters, durable SQL claim ownership, worker recovery,
\*   and scarce credits. ClaimBatch abstracts atomic batched claims.
\* - generation models next_generation fences; QueueCompletion, AcceptCompletion,
\*   and Drop* model delivery, current-generation validation before writes, and
\*   rejection of stale results. ExpireLease/CrashWorker/RecoverWorker model
\*   expiry, process failure, credit release, and worker recovery.
\* - candidate*/verified*/writeGen model artifact output, independent verification,
\*   exact tree identity, and guarded publication (publish). This finite TLA+
\*   design model is not a proof of the Rust/SQL implementation refinement.

====
