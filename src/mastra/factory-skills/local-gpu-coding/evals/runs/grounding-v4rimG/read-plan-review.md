# Explicit read-list retry observations

Acceptance criteria remain those in `rubric.json`. These are prompt/protocol development trials, not independent hold-out model-quality measurements. Fresh workers were used; no claim is made about the previously failing 3090 resume path.

## ReadPlanAsync5090

Transcript: `history://ReadPlanAsync5090`.

Actual successful reads include the local GPU root/guide, Holzman, functional-rust, async skill, NASA safety reference, AI verification doctrine, cancellation/spawn references, corpus instructions/rules, target AGENTS and manifest, concrete implementation ranges, actual test assertions and the exact JSONL book passage. No file writes, Python or check execution appear.

The packet reports rule IDs, bounds the queue stage rather than the entire system, leaves uninspected drain behavior unresolved and marks the test UNVERIFIED. The native read-coverage and retrieval portion passed. It unnecessarily queried a guessed index path inside the target repository; that read failed, was disclosed, and the supplied exact corpus selector succeeded. Its final checklist omitted common rows despite the transcript showing those reads. The packet is not evidence of implementation correctness; its narrative still needs coordinator review.

## ReadPlanStorage3090

Transcript: `history://ReadPlanStorage3090`.

Actual successful reads include the case-specific Fjall skill/references, target instructions/manifests, full book passage, commit body, reopen test and an additionally resolved `persist_strict` body. It distinguishes the two sync call sites and a crash after an acknowledged strict commit from the test's orderly reopen assertions.

Rejected: the transcript contains no common-plan reads of local-gpu-coding, Holzman, functional-rust, their selected references or corpus rules. The case-only “completed” checklist is therefore insufficient. Applicable corpus rule IDs and explicit NOT RUN status are also absent. No assumption is made about why the model omitted shared context; the async retry did receive and follow it, so this is not established as a harness delivery bug.

Dispatch correction: each per-task preflight explicitly names local-gpu-coding and points to persisted common and case read-plan files. A final fresh 3090 retry checks that missing common preflight, not a different storage task. First-attempt failures remain preserved.
