# BEAD: {{bead_id}} — {{title}}

Planner generated: yes  
Planner engine: `skill-tools planner`  
Type: `{{type}}`  
Priority: `P{{priority}}`  
Effort estimate: `{{effort}}`

## Section 0: Clarifications

Clarification status: `RESOLVED`

Resolved clarifications:
- This bead is generated from the active planner session and must be executed through the repository bead workflow.
- The task scope is: {{description}}
- Implementation, tests, proofs, broad verification, and landing must occur in an isolated Git/JJ workspace, not the main coordination checkout.

Open clarifications:
- None at planning time. If research finds ambiguity, update this bead with `[NEEDS CLARIFICATION: ...]` and block before implementation.

Assumptions:
- The cited research files still exist when work starts.
- Existing user changes are unrelated unless research proves otherwise.
- Existing evidence is untrusted until raw command logs and exit statuses are checked.

## Section 1: EARS Requirements

Ubiquitous:
{{L:ears_ubiq}}

Event-driven:
{{event_lines}}

State-driven:
{{state_lines}}

Optional:
{{optional_lines}}

Unwanted:
{{unwanted_lines}}

Complex:
{{complex_lines}}

## Section 2: KIRK Contracts

Preconditions:
{{L:preconditions}}

Postconditions:
{{L:postconditions}}

Invariants:
{{L:invariants}}

## Section 2.5: Research Requirements

Files to read before writing:
{{L:research_files}}

Patterns to search:
{{L:research_patterns}}

Research questions:
{{L:research_questions}}

Research complete when:
- Every file above has been opened and exact relevant source lines are recorded.
- Every pattern above has been searched.
- Duplicate or overlapping beads have been linked or explicitly ruled out.
- The implementation scope has been reduced to the smallest correct change.

## Section 3: Inversion Analysis

Security failures:
- Failure: unsupported proof, lint, or evidence claims hide a defect.
- Prevention: require raw command logs, exact source refs, and independent review.
- Test: truth-serum or black-hat review rejects unsupported claims.

Data integrity failures:
- Failure: the fix appears green while durable/recovery/evidence state remains inconsistent.
- Prevention: write negative tests and exact assertions for the original failure mode.
- Test: targeted regression plus category verification commands.

Integration failures:
- Failure: local targeted tests pass but Moon CI or formal gates fail.
- Prevention: run targeted gates first, then canonical `moon ci`, and classify blockers honestly.
- Test: final evidence includes both targeted logs and global gate status or accepted blocker.

Usability failures:
- Failure: future agents cannot resume work or audit the claim.
- Prevention: maintain bead-local `STATE.md`, research notes, routing ledger, and evidence bundle.
- Test: a new agent can reconstruct state from bead artifacts alone.

## Section 4: ATDD Acceptance Tests

Happy paths:
{{N:happy_tests}}

Error paths:
{{N:error_tests}}

Edge cases:
{{N:edge_tests}}

Contract tests:
{{N:contract_tests}}

## Section 5: E2E Tests

Primary E2E scenario:
1. Claim the bead.
2. Create/verify isolated Git/JJ workspace.
3. Execute the full go-skill lifecycle for this bead.
4. Run targeted commands and `moon ci` or record accepted blocker evidence.
5. Package evidence and close/push only after review approval.

Expected E2E result:
- The final bead update names files changed, tests/proofs run, raw evidence paths, review outcome, landing status, and push status.

## Section 5.5: Verification Checkpoints

Gate 0 — Research:
- Research notes exist and include exact source refs.

Gate 1 — Tests/proofs first:
- A failing behavior test, proof obligation, evidence audit, or exact reproduction exists before implementation changes behavior.

Gate 2 — Implementation:
- The smallest correct fix is implemented without gate weakening.

Gate 3 — Targeted verification:
- Run all contract commands listed in Section 4, or record exact blockers.

Gate 4 — Canonical verification:
- Run `moon ci`, or record why current global state blocks it and which targeted gates passed.

Gate 5 — Review and landing:
- Black-hat/truth-serum/evidence review accepts the claim.
- `bd dolt push` succeeds.
- Code/evidence push succeeds when files changed.

## Section 6: Implementation Tasks

Phase 0 — Research:
{{L:phase_0}}

Phase 1 — Tests/proofs first:
{{L:phase_1}}

Phase 2 — Implementation:
{{L:phase_2}}

Phase 3 — Integration:
{{L:phase_3}}

Phase 4 — Verification and landing:
{{L:phase_4}}

## Section 7: Failure Modes

- Symptom: targeted command passes but global CI fails.
  - Likely cause: global readiness or unrelated existing failure.
  - Debugging: inspect `.moon/cache/ciReport.json` when present and classify local/regression/global.
- Symptom: proof passes but relies on `assume`, `external_body`, `trusted`, `cover!`, hardcoded structures, or shadow types.
  - Likely cause: vacuous proof or proof laundering.
  - Debugging: run trust and harness scans, then route back to proof planning/writing.
- Symptom: evidence claims PASS but raw logs are missing.
  - Likely cause: stale or hallucinated evidence.
  - Debugging: require command, cwd, stdout/stderr, exit status, and tool version.
- Symptom: workspace root checks disagree.
  - Likely cause: invalid isolation setup.
  - Debugging: stop before editing and create a compliant isolated workspace/clone.

## Section 7.5: Anti-Hallucination Guard

Read before write:
{{anti_read_lines}}

APIs/patterns believed to exist:
{{L:known_apis}}

APIs/patterns not to invent:
{{L:forbidden_apis}}

No placeholder values:
{{L:no_placeholders}}

Before claiming done:
- Re-run `bd show <id>`.
- Re-read changed files.
- Confirm raw evidence exists.
- Confirm bead status and Dolt push.

## Section 7.6: Context Survival

Required bead-local artifacts:
- `.beads/<bead-id>/STATE.md`
- `.beads/<bead-id>/research-notes.md`
- `.beads/<bead-id>/routing-ledger.jsonl`
- `.beads/<bead-id>/implementation.md`
- `.beads/<bead-id>/verification-ledger.jsonl`
- `.beads/<bead-id>/evidence-bundle.md`
- `.beads/<bead-id>/truth-serum-report.md`

Recovery instructions:
- Start by reading `STATE.md`, then routing ledger, then the newest raw command evidence.
- Resume from the first incomplete go-skill state. Do not skip based on prose summaries.

## Section 8: Completion Checklist

Tests/proofs:
- [ ] Research notes complete.
- [ ] Failing regression/proof/evidence reproduction exists where applicable.
- [ ] Targeted verification passes with raw logs.
- [ ] `moon ci` passes or blocker is recorded and accepted.

Code/evidence:
- [ ] No forbidden Rust constructs introduced.
- [ ] No lint/proof/test gate weakened.
- [ ] Evidence maps requirement -> source -> test/proof -> raw command.
- [ ] Review findings are repaired or explicitly tracked.

Tracker/landing:
- [ ] Bead updated with evidence summary.
- [ ] Bead closed only after full lifecycle completion.
- [ ] `bd dolt push` succeeds.
- [ ] Code/evidence pushed if files changed.

## Section 9: Context

Related files:
{{L:related_files}}

Similar implementations:
{{L:similar}}

Original task description:
{{description}}

## Section 10: AI Hints

Do:
- Keep the change smaller than the bead.
- Prefer typed errors and exact assertions.
- Use production-bound public APIs for behavior tests.
- Capture raw command evidence.

Do not:
- Do not edit from the main checkout.
- Do not invent tool output or bd IDs.
- Do not weaken lint/proof/test gates.
- Do not treat verifier harnesses as behavior tests.
- Do not treat same-handle storage visibility as durability.

Constitution:
- Contract before proof plan; proof plan before proof writing; tests before implementation; implementation before evidence packaging; evidence before landing.
- If the raw evidence does not support the claim, downgrade the claim or keep the bead open.
