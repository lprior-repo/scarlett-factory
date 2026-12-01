# Paired native-OMP Rust coding experiment

## Method

Each GPU independently implements the same new library in its own directory. Exact selectors: `local-5090-ninfer/qwen3.8-27b-uncensored:high` and `local-3090-llama/qwen3.8-27b-uncensored:high`. Each worker must first read `skill://holzman-rust` and applicable references. No other harness, direct HTTP, Python, recursive delegation, or worker-run build/test/lint/format commands.

The coordinator writes the acceptance suite before either implementation, owns both Cargo manifests and tests, and records the unmodified first submission before checking. Workers may read this contract and their own source only, plus required skills/references; do not inspect the acceptance suite or the other lane. Passing gates: exact behavioral results, successful compilation, rustfmt check, strict source Clippy. Record first-pass failures separately from repaired results. Any repair receives actual diagnostics without changing the contract/tests.

This is one synthetic coding experiment, not a benchmark of general coding quality or throughput. GPU utilization was 5090: 1%, 3090: 98% before dispatch, so elapsed time is not an isolated inference-speed comparison. No production repository is changed.

## API and consumer behavior

Write only your assigned `src/lib.rs`. Package name is `selection_fixture`; manifest and tests are coordinator-owned. Use Rust 2024, `#![no_std]`, `#![forbid(unsafe_code)]`, core only, no dependencies or heap allocation, no external files or subprocesses.

Export:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseError {
    Empty,
    TooLong,
    InvalidSyntax,
    OutOfRange,
    ReversedRange,
}

pub fn parse_selection(input: &str) -> Result<u64, ParseError>;
```

Grammar: a comma-separated nonempty list of tokens. Each token is either one ASCII decimal integer or two ASCII decimal integers separated by exactly one ASCII `-`. Integers have one or more ASCII digits; leading zeros are accepted. No whitespace, signs, Unicode digits, extra separators, or other characters.

Values must be 0 through 63 inclusive. A range `a-b` includes both endpoints and requires `a <= b`. Return a `u64` mask with exactly the selected bits set. Duplicates and overlapping ranges form a union. `0-63` must return `u64::MAX`; bit 63 is valid.

Error precedence is part of the contract:

1. If UTF-8 byte length exceeds 256, return `TooLong` before any other validation.
2. If empty, return `Empty`.
3. Process comma-delimited tokens left to right and return the first token's error; never return a partial mask on error.
4. Within one token, validate the entire grammar before checking numeric bounds. For example `64x`, `64-foo`, and `64-0-1` are `InvalidSyntax`, not `OutOfRange`.
5. For a grammatical token, reject any endpoint above 63 as `OutOfRange`. Arbitrarily long all-zero numbers remain valid within the 256-byte input cap; overflowing nonzero numbers are `OutOfRange`, never panics.
6. Only after both endpoints pass bounds checking, reject descending ranges as `ReversedRange`.

Examples: `0,2-4,63` -> `0x800000000000001d`; `1,1,0-2` -> `7`; `00-002` -> `7`; `1,,2` -> `InvalidSyntax`; `64,?` -> `OutOfRange`; `?,64` -> `InvalidSyntax`; `4-3,64` -> `ReversedRange`.

## Resource and safety contract

Bound work by the input cap and the 64-bit domain; no recursion or unbounded loops. Use checked arithmetic/shifts and checked access, no unsafe, panic/unwrap/expect, placeholder macros, production assertions, lossy casts, ignored fallible results, or warning suppressions. Public API docs must document errors. Prefer bounded iterators. No optimization/performance claim is requested; no benchmark comparison is implied by choosing a fixed bitmask API.

The coordinator runs formatting check, compilation/acceptance tests, and source-only strict Clippy (warnings denied; unwrap/expect/panic/indexing/arithmetic/casts denied). Tests may use standard-library allocation and assertions because they do not ship in the no_std library. This narrow experiment does not claim completion of the skill's full production-release/formal-verification gate.

## Return

Name the file changed, actual skills/reference files read, implementation decisions, and unexecuted checks. Do not claim tests pass: the coordinator runs them.
