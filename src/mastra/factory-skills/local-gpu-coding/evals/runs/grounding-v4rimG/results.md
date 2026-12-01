# Local GPU grounding verification

## Change

`~/.agents/skills/local-gpu-coding` now combines mandatory Holzman/functional Rust loading, task-specific specialist selection, native page-cited book retrieval and a selective map of existing Rust repositories. The native dispatch template points each task at its preflight and requires common plus case-specific reads. Applicable reference paths and target instructions are explicit, not delegated to a vague “follow references” sentence.

Workers must inspect actual code bodies, report version constraints and unverified tests, and avoid whole-repository/book dumps, Python-backed corpus commands, unrelated worktrees and edits to reference sources. The coordinator rejects missing reads and unsupported claims based on transcript/source evidence.

## Observed verification

- OMP discovery resolves the updated visible skill from `.agents`, source `agents:user`. `skill-discovery.json` is preserved.
- `jq` validated seven uniquely numbered evaluation specifications. This is not seven model-evaluation passes.
- Native SQLite/JSONL corpus retrieval worked for cancellation, atomics and durability, including exact full metadata after a truncated SQLite title and an honest empty search. Details: `retrieval.md`.
- Actual code and behavior-test assertions were inspected. No target Rust suite, compiler, linter or formatter was run because the change is to skill instructions, not Rust source.

## Native worker trials

### RTX 5090 — `local-5090-ninfer/qwen3.8-27b-uncensored:high`

`GroundAsync5090` was rejected: skipped target instructions/applicable references, declaration-summary reads and overbroad claims. Failure retained in `async-first-review.md` and `async-first-transcript.md`.

`ReadPlanAsync5090` successfully read the mandatory skills, selected references, async specialist, corpus rules, target instructions/manifest, full selected passage, implementation bodies and test assertions. Its transcript establishes the read coverage, not the self-reported checklist. It disclosed a failed guessed index path and recovered using the supplied exact corpus selector. Its output distinguishes the queue stage from total system bounds and marks tests UNVERIFIED. Common checklist rows were omitted from the response despite being read; coordinator review remains required. See `async-read-plan-transcript.md` and `read-plan-review.md`.

### RTX 3090 — `local-3090-llama/qwen3.8-27b-uncensored:high`

`GroundStorage3090` was rejected for skipped target instructions/references and unsupported claims. `ReadPlanStorage3090` read the explicit case list but skipped common prerequisites, including Holzman. Both failures and transcripts are retained.

`PacketStorage3090` used explicit common/case packet files. Its inspected transcript shows successful reads of **all required common and case paths**, including Holzman, functional-rust, selected references, Fjall, target instructions/manifests, corpus rules, the exact book passage and actual source/test bodies. It returned corpus rule IDs, a reproducible citation, manifest constraints and explicit UNVERIFIED/NOT RUN status. No writes, Python, commands, delegation or test execution appear in this final transcript. See `storage-packet-transcript.md`.

Read coverage passed; the prose is not blindly accepted. In particular, checking an `aborted` flag is not proof that illegal states are unrepresentable, and a pre-commit injected error does not establish invisibility for every possible downstream commit failure. Those overgeneralizations are **not accepted evidence**. The observed source fact is narrower: those explicit early-return branches do not call the underlying commit. Compiler, behavior tests and independent review remain the coding gates.

## Limits

- This validates source access, task-specific skill loading and the explicit read-plan protocol in these observed trials. It does not prove universal adherence by every future agent or every returned technical statement.
- No paired baseline-versus-grounded coding benchmark was run. No quality, parity, speed or throughput gain is claimed.
- Candidate source locations were supplied by the coordinator. This was not blind retrieval. Prompts were refined after failures, so these are development trials, not independent held-out results.
- Different cases ran on different GPUs; their outputs or durations are not comparable performance measurements.
- Fresh 3090 tasks succeeded. The earlier unsupported-image failure during a resumed coding repair was not retested or repaired here.
- The books repository and reference Rust repositories were read-only. Changes and retained evidence stay under `.agents`; no harness settings, providers or services were changed.
