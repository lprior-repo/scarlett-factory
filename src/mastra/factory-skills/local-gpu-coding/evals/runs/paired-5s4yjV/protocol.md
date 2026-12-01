# Paired coding benchmark: preregistration v1

Question: Does the new local-gpu-coding grounding packet improve first-submission Rust correctness over the earlier mandatory-Holzman baseline, on three fresh finite tasks?

Twelve fresh native OMP tasks: 3 contracts x 2 arms x 2 exact routes. No resumed workers, repair turns, parent implementation fixes, fallback routes, inference-server changes or Python. At most one active request per route from this coordinator. Neither sampling seed nor server background load is controlled; results are a small descriptive pilot, not a statistically generalizable claim or model-weight attestation.

Routes: local-5090-ninfer/qwen3.8-27b-uncensored:high and local-3090-llama/qwen3.8-27b-uncensored:high. Explicit task model selector is the evidence of requested route, not proof of GPU hardware/weights used server-side.

Arms: both load Holzman, functional-rust and applicable shared references; both async cells also load async-rust-reviewer and applicable async references. Baseline gets the frozen earlier protocol, contract and manifest, without book/local-repository grounding. Grounded additionally loads the current local-gpu-coding protocol and a preselected book/repository packet. This isolates the incremental grounding bundle conditional on common Rust safety guidance, not every component separately. Candidate examples are not this benchmark's solutions.

Counterbalanced fixed dispatch waves (5090 / 3090):
1. frame baseline / frame grounded
2. frame grounded / frame baseline
3. ledger grounded / ledger baseline
4. ledger baseline / ledger grounded
5. async baseline / async grounded
6. async grounded / async baseline
Fresh context each cell. No candidate may inspect another cell, held-out test, reference solution, negative control or score. Workspaces share a Unix account: separation is an instruction boundary, NOT a security sandbox. Transcript read audits will disclose observed leakage/violations. No claims of inaccessible tests.

Before candidate dispatch: freeze contracts, prompts/read packets, Cargo manifests/locks, tests, Rust scoring runner, skill snapshots and schedule with SHA256. Coordinator owns acceptance criteria. Local assistants may help draft synchronous test/control artifacts before the freeze; coordinator reviews exact assertions. The same model families can therefore contribute to test creation in separate contexts: this is not independent external validation. Controls and tests are never supplied to candidate contexts. Three positive reference controls must pass; one deliberate semantic mutant per task must fail a relevant assertion. This establishes basic oracle sensitivity, not exhaustive mutation adequacy.

Primary endpoint: per-cell first-submission public API behavior success (all frozen integration tests pass). Compile failures and timeouts are failures; infrastructure failures reported separately and retained in the attempted-cell denominator. Secondary endpoints: compilation, individual test counts, formatting, strict production-only Clippy, required-read compliance. Do not conflate style failure with functional failure. Test counts are not independent samples. No source-text-only correctness tests. No output-derived test changes after dispatch. A discovered grader defect invalidates the affected comparison rather than silently adjusting it.

Scoring: pinned nightly-2026-04-27, offline/locked Cargo. Each cell's immutable source snapshot is evaluated once. Behavior: cargo test --test acceptance -- --test-threads=1, external 120-second process-tree timeout. Formatting: cargo fmt --check. Clippy: production library only, warnings denied, pedantic/nursery and Holzman safety lints. No dependency/security/coverage/proof suites asserted. Assertions, controlled panic injection and mutable fixtures are allowed in tests. No hardware throughput, allocation count, performance or full formal-correctness claims.

Report every cell, paired win/tie/loss by GPU/task, first-pass counts, instruction violations and infrastructure problems. Preserve raw stdout/stderr, exit codes, task transcripts, sources, hashes and this protocol. No universal superiority, no larger-model parity claim, no p-value from correlated hand-picked tasks. Each arm has only three tasks per route and one completion per task; larger randomized/repeated repo-patch studies would be required for general conclusions.
