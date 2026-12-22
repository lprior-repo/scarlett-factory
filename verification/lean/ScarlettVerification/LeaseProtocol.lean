module

public import Veil

veil module LeaseProtocol

enum task = {taskA, taskB}
enum status = {queued, leased, failed, published}
enum generation = {g0, g1, g2, g3}
enum credit = {credit0, credit1, credit2}

individual credits : credit
function taskStatus : task → status
function generationOf : task → generation
function acceptedGeneration : task → generation
function independentlyVerified : task → Bool
function artifactMatchesTree : task → Bool
function artifactWrites : task → Nat

#gen_state

after_init {
  credits := credit2
  taskStatus T := queued
  generationOf T := g0
  acceptedGeneration T := g0
  independentlyVerified T := false
  artifactMatchesTree T := false
  artifactWrites T := 0
}

action acquire (t : task) {
  require credits ≠ credit0
  require taskStatus t = queued
  require generationOf t ≠ g3
  if credits = credit2 then
    credits := credit1
  else
    credits := credit0
  if generationOf t = g0 then
    generationOf t := g1
  else if generationOf t = g1 then
    generationOf t := g2
  else
    generationOf t := g3
  taskStatus t := leased
  independentlyVerified t := false
  artifactMatchesTree t := false
}

action recover (t : task) {
  require credits ≠ credit0
  require taskStatus t = failed
  require generationOf t ≠ g3
  if credits = credit2 then
    credits := credit1
  else
    credits := credit0
  if generationOf t = g0 then
    generationOf t := g1
  else if generationOf t = g1 then
    generationOf t := g2
  else
    generationOf t := g3
  taskStatus t := leased
  independentlyVerified t := false
  artifactMatchesTree t := false
}

action finishTask (t : task) (suppliedGeneration : generation) {
  require taskStatus t = leased
  require suppliedGeneration = generationOf t
  require credits ≠ credit2
  taskStatus t := queued
  if credits = credit0 then
    credits := credit1
  else
    credits := credit2
  acceptedGeneration t := suppliedGeneration
  independentlyVerified t := false
  artifactMatchesTree t := false
}

action failOrExpire (t : task) {
  require taskStatus t = leased
  require credits ≠ credit2
  taskStatus t := failed
  acceptedGeneration t := generationOf t
  independentlyVerified t := false
  artifactMatchesTree t := false
  if credits = credit0 then
    credits := credit1
  else
    credits := credit2
}

action rejectStaleCompletion (t : task) (suppliedGeneration : generation) {
  require taskStatus t = leased
  require suppliedGeneration ≠ generationOf t
  -- Rejection is an intentional stutter: stale completion changes no state.
}

action verifyArtifact (t : task) (verified sameTree : Bool) {
  require taskStatus t = queued
  require acceptedGeneration t = generationOf t
  independentlyVerified t := verified
  artifactMatchesTree t := sameTree
}

action publish (t : task) {
  require taskStatus t = queued
  require generationOf t ≠ g0
  require acceptedGeneration t = generationOf t
  require independentlyVerified t = true
  require artifactMatchesTree t = true
  taskStatus t := published
  artifactWrites t := artifactWrites t + 1
}

action rejectIndependentPublication (t : task) (claimedGeneration : generation) {
  require taskStatus t = queued
  require claimedGeneration ≠ acceptedGeneration t ∨
    independentlyVerified t = false ∨ artifactMatchesTree t = false
  -- Rejection is an intentional stutter: unverified or mismatched artifacts are not published.
}

action rejectStaleTaskA {
  require taskStatus taskA = leased
  require generationOf taskA = g2
  require generationOf taskA ≠ g1
  -- The stale g1 completion cannot mutate the active g2 lease or its output.
}

action rejectUnverifiedTaskA {
  require taskStatus taskA = queued
  require acceptedGeneration taskA = g1
  require independentlyVerified taskA = false ∨ artifactMatchesTree taskA = false
  -- An artifact that was not independently verified on the expected tree is rejected without writes.
}

invariant [credit_accounting]
  (credits = credit2 ↔ taskStatus taskA ≠ leased ∧ taskStatus taskB ≠ leased) ∧
  (credits = credit1 ↔
    (taskStatus taskA = leased ∧ taskStatus taskB ≠ leased) ∨
    (taskStatus taskA ≠ leased ∧ taskStatus taskB = leased)) ∧
  (credits = credit0 ↔ taskStatus taskA = leased ∧ taskStatus taskB = leased)
invariant [generation_never_rewinds]
  ∀ t, acceptedGeneration t = generationOf t ∨ taskStatus t = leased
invariant [lease_uses_a_newer_generation]
  ∀ t, taskStatus t = leased → acceptedGeneration t ≠ generationOf t
invariant [artifact_write_matches_publication]
  ∀ t, artifactWrites t = if taskStatus t = published then 1 else 0
invariant [publication_requires_current_verified_matching_artifact]
  ∀ t, taskStatus t = published →
    generationOf t ≠ g0 ∧ acceptedGeneration t = generationOf t ∧
    independentlyVerified t = true ∧ artifactMatchesTree t = true ∧ artifactWrites t = 1
invariant [failed_or_expired_lease_returns_credit]
  ∀ t, taskStatus t = failed →
    (credits ≠ credit0) ∨ taskStatus (if t = taskA then taskB else taskA) = leased

set_option veil.smt.trust false

#gen_spec
#check_invariants
#gen_theorems

#check rejectStaleCompletion_lease_uses_a_newer_generation
#check rejectStaleCompletion_generation_never_rewinds
#check rejectIndependentPublication_publication_requires_current_verified_matching_artifact
#check failOrExpire_credit_accounting
#check failOrExpire_generation_never_rewinds

#check_action rejectStaleCompletion
#check_action rejectIndependentPublication
#print axioms rejectStaleCompletion_generation_never_rewinds
#print axioms rejectIndependentPublication_publication_requires_current_verified_matching_artifact
#print axioms failOrExpire_credit_accounting
sat trace [stale_worker_after_recovery] {
  acquire
  failOrExpire
  recover
  rejectStaleTaskA
  assert (generationOf taskA = g2)
  assert (taskStatus taskA = leased)
  assert (artifactWrites taskA = 0)
}

sat trace [unverified_publication_rejected] {
  acquire
  finishTask
  rejectUnverifiedTaskA
  assert (taskStatus taskA = queued)
  assert (artifactWrites taskA = 0)
}

sat trace [verified_matching_artifact_publishes] {
  acquire
  finishTask
  verifyArtifact
  publish
  assert (taskStatus taskA = published)
  assert (artifactWrites taskA = 1)
}

#model_check {} {} (sequential := true)

end LeaseProtocol
