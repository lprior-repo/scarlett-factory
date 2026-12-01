# Native OMP paired Rust experiment

## Method

Both local routes received the same `contract.md` in separate workspaces. Workers owned only their `src/lib.rs`; the coordinator wrote the manifests and `acceptance.rs` before submission. The 21 public-API test functions include 18,256 enumerated/generated cases plus fixed edge cases. Tests and contract are not adjusted to accommodate submissions.

- 5090: `local-5090-ninfer/qwen3.8-27b-uncensored:high`, worker `Code5090Selection`.
- 3090: `local-3090-llama/qwen3.8-27b-uncensored:high`, worker `Code3090Selection`.
- Native OMP task dispatch only; no other harness, Python, direct HTTP adapter or external dependencies.
- Both inspected startup histories show `read(skill://holzman-rust)` before source creation, plus the NASA/JPL, zero-cost and latency/throughput references and Rust corpus rules.
- Toolchain and methodological caveats: `experiment.json`. Initial contract/test/manifest hashes: `predeclared.sha256`.

## Observed submissions

| Route / submission | Format | Acceptance tests | Strict source Clippy |
| --- | --- | --- | --- |
| 5090 first pass | Diff reported; exit not captured | Compile error E0308; tests not run | Blocked by compile error |
| 5090 repair 1 | Pass | 21/21 | Fail: 25 diagnostics |
| 5090 repair 2 | Fail | 20/21 | Not run: behavior failure |
| 5090 repair 3 | Pass | 21/21 | Fail: one documentation-backtick diagnostic |
| 5090 coordinator doc correction | No formatting-sensitive change | No executable-code change | Pass |
| 3090 first pass | Pass | 20/21 | Not run: behavior failure |
| 3090 repair 1 | Pass | Compile errors E0308; tests not run | Not run: compilation failure |
| 3090 repair 2 attempt | No new source | Blocked by provider HTTP 500 | Not run |

The coordinator's only implementation-file edit was adding backticks around `validate_digits()` in one 5090 documentation comment. No coordinator-authored executable Rust fixes were applied.

Final status: the 5090 implementation passes the measured gates after three local repair rounds and the documentation-only correction. The 3090 implementation is not accepted: its current source still fails compilation, and the second repair request could not complete. No model substitution was used.

`input-integrity.log` confirms the contract, shared tests and both manifests still match their predeclared SHA-256 hashes.

### Concrete failures

- 5090 first pass returned a `Result<(), ParseError>` from a function promising `Result<u64, ParseError>`.
- 5090 repair 2 regressed previously passing behavior: `999999999999999999999x` returned `OutOfRange` instead of `InvalidSyntax`.
- 3090 first pass returned `OutOfRange` instead of `InvalidSyntax` for `64-foo`.
- 3090 repair 1 supplied `u8` arguments to `checked_shl`, which requires `u32`.

- The 3090 follow-up exhausted 10 retries with `500 image input is not supported - hint: if this is unexpected, you may need to provide the mmproj (type=server_error)`. Repeated errors are captured in `gpu3090/provider-errors.jsonl`. No image content blocks were found in the stored worker transcript; the outgoing HTTP payload was not captured, so the responsible layer is unconfirmed. This is a separate infrastructure failure, not a Rust-test failure.

Each raw submission and its command output is preserved as `gpu*/first-pass.{rs,log}` or `gpu*/repair-N.{rs,log}`. The final 5090 lint result is in `gpu5090/final-clippy.log`.

## Checks

Run from this directory, substituting `gpu3090` for `gpu5090` as needed:

```sh
rustfmt +nightly-2026-04-27 --edition 2024 --check gpu5090/src/lib.rs
cargo +nightly-2026-04-27 test --offline --manifest-path gpu5090/Cargo.toml --test acceptance
cargo +nightly-2026-04-27 clippy --offline --manifest-path gpu5090/Cargo.toml --lib -- \
  -D warnings -D unsafe_code \
  -D clippy::unwrap_used -D clippy::expect_used \
  -D clippy::panic -D clippy::panic_in_result_fn \
  -D clippy::todo -D clippy::unimplemented -D clippy::dbg_macro \
  -D clippy::indexing_slicing -D clippy::string_slice -D clippy::get_unwrap \
  -D clippy::arithmetic_side_effects -D clippy::as_conversions \
  -D clippy::let_underscore_must_use -D clippy::await_holding_lock -D clippy::pedantic
```

## Interpretation

Successful skill reads do not imply correct or policy-compliant code. Both initial submissions failed acceptance; one lint-repair pass introduced a semantic regression. Preserve first-pass failures and rerun independent behavior checks after executable-code repairs.

This is one synthetic contract per route, not evidence of general coding parity or a causal skill benefit. No no-skill control, repeated trials, production proof gate or throughput measurement was performed. The 3090 was already at 98% GPU utilization before dispatch, so elapsed times must not be treated as an isolated GPU speed comparison.

The next harness investigation should capture the native OMP 3090 follow-up request and corresponding server diagnostics, then exercise a text-only multi-turn regression. The experiment does not establish whether request serialization or server interpretation caused the vision error. Repeated deterministic input failures should be surfaced rather than hidden behind retries.
