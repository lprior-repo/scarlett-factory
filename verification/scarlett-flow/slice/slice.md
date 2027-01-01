# scarlett-flow slice: independently certified

Certifies the `judge` verdict projection
(`crates/scarlett-runtime/src/flow/steps/sandbox/verdict.rs`) against
recorded outputs, without importing the owner crate. The validator in
`src/lib.rs` is re-implemented from the owner output shapes; the
recorded builders in `src/recorded.rs` emit exactly those shapes.

## Owner shapes bound

- `Report { variant, per_lane, receipt, code_findings, gate_failures, diagnostics }`
- `per_lane: [Entry; 10]` in `RELEASE` order, `Entry { lane, outcome }`
- `Receipt { schema_version: 1, scope: "Release", source_digest, cargo_lock_digest,
  policy_digest, toolchain_digest, lanes: [Proof; 10] }`, digests are 64-char
  lowercase hex.
- `Proof { lane, evidence_digest, clean }`, where `evidence_digest` is the
  blake3 hex of the lane's `Evidence` JSON.
- `Evaluation::Clean { evidence }`, `Evidence { command: Invocation,
  tool_version, exit_status: Exited { code: 0 }, parsed_result_digest }`,
  `Invocation { executable, argv }` must start with the lane's command prefix.
- `Evaluation::Findings`, `Failed`, `Skipped`, `Diagnostic { severity, message }`.
- Exit codes `0` (Pass), `1` (Reject), `2` (PolicyError), `3`/`4` (startup),
  anything else is invalid. `project` adds `base`, `commit` and a sha256
  `report_sha256` of stdout.

## Candidate binding

A candidate Pass is valid only when every lane is `Clean` and its
`Evidence` blake3 binds to the receipt `Proof` at the same index, in
`RELEASE` order. Rehashing a mutated lane's evidence to its proof, or
swapping two proofs, must flip the verdict; a shape-only check is not
enough. The slice proves both directions.

## Failure handling

Every malformed, truncated, oversized, reordered or code-mismatched
recorded output must return `Err("judge_report")` (or a startup failure
class) and never panic, leak diagnostics, or leak a secret into the
summary. A large Reject retains rule ids but no diagnostics or
credentials.

## Gates

- `cargo test --locked` in this directory.
- `cargo run --locked` prints the certification table and exits 0 only
  when every recorded case passes.

No external effects, no network, no files, no secrets. All digests and
evidence are synthetic (`d` x 64, `1.97.1`).
