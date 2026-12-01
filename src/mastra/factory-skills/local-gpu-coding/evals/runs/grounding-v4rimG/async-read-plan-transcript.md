# ReadPlanAsync5090 (idle)

## user

Complete assignment thoroughly:

# Goal
Ground a hypothetical bounded async fetch cancellation change in /home/lewis/src/track-scrapper-v2; ownership none.
# Required case read plan
1. skill://async-rust-reviewer
2. /home/lewis/.agents/skills/async-rust-reviewer/references/cancellation-safety.md and references/spawn-discipline.md in the same directory.
3. /home/lewis/src/track-scrapper-v2/AGENTS.md and Cargo.toml. If target-specific applicable instructions change the task constraints, report them; no tooling installation or execution.
4. /home/lewis/src/books/dataset/chunks.jsonl?q=select(.book == "async-rust-book-official" and .pages == [32,33])&limit=1
5. /home/lewis/src/track-scrapper-v2/src/browser/interception.rs:100-210 and /home/lewis/src/track-scrapper-v2/src/browser/lifecycle.rs:90-170 (actual bodies, not declaration summaries).
6. /home/lewis/src/track-scrapper-v2/src/browser/review_tests.rs:715-742 (controlled cancellation test assertions). If current locations moved, resolve the symbol before reporting.
# Acceptance
Explain the observed caller-cancellation branch and cleanup/resource assertions. Bound claims to the channel/concurrency stage actually inspected; do not derive a total system-resource limit or assert uninspected admission behavior. Do not call all Tokio APIs cancellation-safe. Do not infer that declared MSRV means no nightly toolchain. Mark tests UNVERIFIED and missing callees unresolved. No code changes. Return the evidence packet and explicit completed/missing read plan, not a long tutorial.

## assistant

→ read(skill://async-rust-reviewer) ⇒ ok · 444 lines
→ read(skill://holzman-rust) ⇒ ok · 396 lines
→ read(skill://functional-rust) ⇒ ok · 116 lines
→ read(/home/lewis/.agents/skills/local-gpu-coding/SKILL.md) ⇒ ok · 79 lines
→ read(/home/lewis/.agents/skills/local-gpu-coding/references/grounding.md) ⇒ ok · 87 lines
→ read(xd://read/sources) ⇒ ok · 16 lines
→ read(/home/lewis/.agents/skills/holzman-rust/references/nasa-jpl-standards.md) ⇒ ok · 210 lines
→ read(/home/lewis/.agents/skills/functional-rust/references/rust-ai-verification-doctrine.md) ⇒ ok · 86 lines
→ read(/home/lewis/src/books/AGENTS.md) ⇒ ok · 70 lines
→ read(/home/lewis/src/books/BEST_PRACTICES.md) ⇒ ok · 105 lines

## assistant

→ read(/home/lewis/.agents/skills/async-rust-reviewer/references/cancellation-safety.md) ⇒ ok · 149 lines
→ read(/home/lewis/.agents/skills/async-rust-reviewer/references/spawn-discipline.md) ⇒ ok · 127 lines
→ read(/home/lewis/src/track-scrapper-v2/AGENTS.md) ⇒ ok · 86 lines
→ read(/home/lewis/src/track-scrapper-v2/Cargo.toml) ⇒ ok · 66 lines
→ read(/home/lewis/src/track-scrapper-v2/src/browser/interception.rs:100-210) ⇒ ok · 125 lines
→ read(/home/lewis/src/track-scrapper-v2/src/browser/lifecycle.rs:90-170) ⇒ ok · 98 lines
→ read(/home/lewis/src/track-scrapper-v2/src/browser/review_tests.rs:715-742) ⇒ ok · 36 lines
→ read(/home/lewis/src/track-scrapper-v2/index.db?q=SELECT book,pages FROM fts WHERE fts MATCH '"cancellation" AND "safe"' ORD…) ⇒ error · 1 line — Path '/home/lewis/src/track-scrapper-v2/index.db' not found
→ read(/home/lewis/src/books/dataset/chunks.jsonl?q=select(.book == "async-rust-book-official" and .pages == [32,33])&limit=1) ⇒ ok · 11 lines

## assistant

# Grounding packet: bounded async fetch cancellation in track-scrapper-v2

## Read plan: completed

| # | Path | Status | Notes |
|---|------|--------|-------|
| 1 | skill://async-rust-reviewer | READ | Phase 4 rules on cancellation safety, select! drop semantics |
| 2 | async-rust-reviewer/references/cancellation-safety.md | READ | select! drops losing futures; RAII/Drop runs for owned resources |
| 2b | async-rust-reviewer/references/spawn-discipline.md | READ | JoinSet ownership; cancellation/abort semantics |
| 3 | track-scrapper-v2/AGENTS.md | READ | Single-crate; bounded concurrency, own spawned tasks, cancellation correctness required |
| 3b | track-scrapper-v2/Cargo.toml | READ | tokio 1.x with rt/sync; chromiumoxide 0.9.1; edition 2024; strict lint set |
| 4 | index.db FTS query | FAILED | index.db not found in /home/lewis/src/track-scrapper-v2/ |
| 4b | dataset/chunks.jsonl?q=select(.book=="async-rust-book-official" and .pages==[32,33]) | READ | Chunk id async-rust-book-official:32-33; confirms cancellation safety = correct at every await point |
| 5a | src/browser/interception.rs:100-210 | READ | install() body; run() method with select! |
| 5b | src/browser/lifecycle.rs:90-170 | READ | capture_and_close() select! branch; teardown() |
| 6 | src/browser/review_tests.rs:715-742 | READ | given_external_fetch_cancellation… test |

## Applicable corpus rule IDs
- ASY-2 (must): Bound every channel/stream — `mpsc::channel(PENDING_REQUESTS)` bounds the admission stage.
- ASY-3 (should): Document cancel-safety — inspected in this packet; not a documentation requirement here.
- ASY-1 (must): No blocking work on executor — spawn_blocking/Rayon routing per async-rust-reviewer rules.
- holzman-rust `power10_bounded_loops`: bounded drain (`drain(&mut tasks)` with timeout).

## Book evidence
**async-rust-book-official pp.32-33** (chunk `async-rust-book-official:32-33`): Cancellation = dropping a future. Code must be correct at every `await` point (cancellation safety). Tokio-specific facilities: `JoinHandle::abort`, `CancellationToken`, implicit cancellation by `select!`. This chunk underpins the correctness claim that `tokio::select!` dropping the in-flight fetch is safe only if the system is in a valid state when the future is dropped.

## Source inspection observations

### Caller-cancellation branch (lifecycle.rs:142-147)
```rust
let result = tokio::select! {
    () = reply.closed() => Err(anyhow!("browser acquisition cancelled by caller")),
    result = operation => result.context("browser request timed out")...,
};
```
- `reply.closed()` monitors the oneshot sender that the caller holds; dropping the receiver (caller side) fires this branch.
- This is `tokio::select!`'s implicit cancellation: the "losing" branch (`operation`, which wraps the entire browser fetch) is dropped.
- `operation` includes the timeout, the interceptor install, and the page fetch via `interceptor.run()`.

### Interceptor run method (interception.rs:193-210)
```rust
pub async fn run(&mut self, operation) -> Result<PageCapture> {
    let result = tokio::select! {
        result = operation => result,
        stopped = self.tasks.join_next() => stopped_result(stopped),
        stopped = self.guards.join_next() => stopped_result(stopped),
    };
    // ...
}
```
- `self.tasks` and `self.guards` are `JoinSet`s owned by the `Interception` struct.
- The interception task is spawned via `tasks.spawn(...)` (interception.rs:163).
- When `operation` (the page fetch) completes or is dropped, this method returns and the `Interception` value becomes available for teardown.

### JoinSet ownership model
The spawned interception future is **owned** by the `JoinSet` held inside `Interception`. When the caller drops the fetch (`drop(pending)` in the test), the `select!` in `lifecycle::run` picks the `reply.closed()` branch, dropping the operation. The `Interception` struct (containing the `JoinSet`) is then passed to `teardown()`, which (per the test) must drain the tasks.

The test calls `super::lifecycle::drain(&mut tasks)` explicitly on the browser's fetch set, confirming that task cleanup is part of the ownership model.

### Test assertions (review_tests.rs:715-742)
The test `given_external_fetch_cancellation_when_caller_drops_then_owned_tasks_pages_and_connections_are_drained` asserts that after controlled caller cancellation:

1. `drain(&mut tasks)` completes within 15 seconds (`timeout(15s)`)
2. `tasks.is_empty()` — all spawned tasks are joined
3. `safe.active.load(Ordering::SeqCst) == 0` — no in-flight HTTP requests
4. `browser.chromium.pages().await?.len() == initial_pages` — all pages opened during the fetch are closed
5. `browser.close()` and `safe.close()` succeed — connections and state clean

This is a **full resource drain assertion**: the caller-dropped branch must result in complete cleanup of tasks, pages, and connections.

## Evidence chain

1. **Corpus**: async-rust-book-official pp.32-33 states `select!` cancels the losing future by dropping it; code must be correct at any `await` point.
2. **Source**: `lifecycle.rs` uses `tokio::select!` with `reply.closed()` as the caller-cancellation branch; dropping the fetch drops the entire `operation`.
3. **Ownership**: `Interception.install()` spawns the interception task into a `JoinSet` field; the spawned future is owned and joinable.
4. **Cleanup test**: `review_tests.rs` asserts that after caller cancellation, `drain` empties the tasks, page count returns to baseline, and active request count is zero.

## Boundaries and limitations

- **Channel bound, not system bound**: `mpsc::channel(PENDING_REQUESTS)` bounds the *admission queue*; it does not bound total in-flight connections or memory for the entire system. `buffer_unordered(CONCURRENT_REQUESTS)` bounds concurrency of request fulfillment.
- **Test is UNVERIFIED**: The test source asserts correct behavior, but execution is not performed in this grounding pass. The test's assertions describe the required behavior, not proven results.
- **drain() implementation unresolved**: This packet confirms the test calls `drain(&mut tasks)` but does not inspect `lifecycle::drain()`'s implementation. The drain mechanism (JoinSet join_next loop, timeout, abort) is inferred from the test's assertions, not inspected.
- **tokio::select! documentation**: The book chunk confirms the implicit cancellation model; no external Tokio docs were consulted.
- **No total system resource limit derived**: The observed bound applies to this crate's browser interception pipeline only.

## Grounded change hypothesis
A bounded async fetch cancellation change in this crate would involve: the caller's ability to drop a pending fetch via `tokio::select!` + `oneshot::Sender::closed()`; the `Interception` struct's ownership of spawned tasks via `JoinSet`; and a drain mechanism that ensures all spawned tasks, browser pages, and in-flight requests are cleaned up before the caller is allowed to proceed or close the browser.
