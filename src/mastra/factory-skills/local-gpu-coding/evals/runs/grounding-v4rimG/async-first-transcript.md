# GroundAsync5090 (idle)

## user

Complete assignment thoroughly:

# Target
Prepare grounding for a hypothetical bounded async browser-fetch cancellation change in /home/lewis/src/track-scrapper-v2. Write ownership: none. Discover and read applicable target instructions and Cargo manifest.
# Evidence
Select the specialist skill from the actual task, not every dependency. Native FTS query cancellation AND safe returns an async-rust-book-official hit at corpus pages 32-33; retrieve/read the exact full chunk. Candidate implementation: src/browser/interception.rs (bounded mpsc at observed line127), src/browser/lifecycle.rs (select around124); inspect the relevant concrete body. Candidate behavior test: src/browser/review_tests.rs, given_external_fetch_cancellation_when_caller_drops_then_owned_tasks_pages_and_connections_are_drained, observed lines715-742. Lines can move: resolve the current symbol. Read the actual assertions.
# Acceptance
Explain a concrete cancellation/resource invariant and bounded-queue assumption; cite observed contents and relevant versions. Mark the test unverified. Do not add loom merely because Tokio is used, and do not run Chromium or any checks. Return a compact packet and remaining questions; no code changes.

## assistant

→ read(skill://local-gpu-coding) ⇒ ok · 79 lines
→ read(/home/lewis/.agents/skills/local-gpu-coding/references/grounding.md) ⇒ ok · 79 lines
→ read(/home/lewis/src/track-scrapper-v2/Cargo.toml) ⇒ ok · 66 lines
→ grep(AGENTS\.md|BEST_PRACTICES\.md @ /home/lewis/src/track-scrapper-v2) ⇒ ok · 1 line

## assistant

→ read(skill://holzman-rust) ⇒ ok · 396 lines
→ read(skill://functional-rust) ⇒ ok · 116 lines
→ read(skill://async-rust-reviewer) ⇒ ok · 444 lines
→ read(/home/lewis/src/books/AGENTS.md) ⇒ ok · 70 lines
→ read(/home/lewis/src/books/BEST_PRACTICES.md) ⇒ ok · 105 lines

## assistant

→ read(/home/lewis/src/books/index.db?q=SELECT book,pages FROM fts WHERE fts MATCH '"cancellation" AND "safe"' ORDER BY bm25(f…) ⇒ ok · 5 lines
→ glob(/home/lewis/src/track-scrapper-v2/src) ⇒ ok · 143 lines

## assistant

→ read(/home/lewis/src/books/dataset/chunks.jsonl?q=select(.book == "async-rust-book-official" and .pages == [32,33])&limit=1) ⇒ ok · 11 lines
→ read(/home/lewis/src/track-scrapper-v2/src/browser/interception.rs) ⇒ ok · 48 lines
→ read(/home/lewis/src/track-scrapper-v2/src/browser/lifecycle.rs) ⇒ ok · 49 lines
→ read(/home/lewis/src/track-scrapper-v2/src/browser/review_tests.rs) ⇒ ok · 201 lines

## assistant

→ grep(given_external_fetch_cancellation_when_caller_drops_then_owned_tasks_pages_and_connections_are_drained @ /home/lewis/sr…) ⇒ ok · 5 lines
→ grep(given_timeout_and_error_when_fetch_finishes_then_pages_and_owned_interception_are_drained @ /home/lewis/src/track-scrap…) ⇒ ok · 5 lines

## assistant

→ read(/home/lewis/src/track-scrapper-v2/src/browser/review_tests.rs:715-745) ⇒ ok · 42 lines
→ read(/home/lewis/src/track-scrapper-v2/src/browser/review_tests.rs:509-540) ⇒ ok · 44 lines

## assistant

→ grep(mpsc::channel\(|channel\((\d+)\) @ /home/lewis/src/track-scrapper-v2/src/browser/interception.rs) ⇒ ok · 5 lines
→ grep(select! @ /home/lewis/src/track-scrapper-v2/src/browser/lifecycle.rs) ⇒ ok · 5 lines
→ grep(const MAX_PAGE_REQUESTS|CONCURRENT_REQUESTS|PENDING_REQUESTS @ /home/lewis/src/track-scrapper-v2/src/browser/intercepti…) ⇒ ok · 19 lines

## assistant

# Evidence Packet: Bounded Async Browser-Fetch Cancellation

## Target
- **Crate:** `track-scrapper-v2` (v0.1.0, edition 2024, Rust 1.94)
- **Runtime:** `tokio` v1 (macros, rt, sync, time, fs, process, net, io-util)
- **Browser driver:** `chromiumoxide` v0.9.1 (CDP)
- **Lint policy:** `unsafe_code = forbid`, `unwrap_used = deny`, `panic = deny`, `await_holding_lock = deny`

## Skills Loaded
- `holzman-rust` — mandatory for Rust implementation; bounded loops, allocation discipline, panic-free
- `functional-rust` — mandatory; zero-panic, iterator pipelines, functional core/async shell
- `async-rust-reviewer` — structural correctness, spawn discipline, cancellation safety, bounded channels

## Book Evidence
**Citation:** `async-rust-book-official` pp. 32-33 (chunk ID `async-rust-book-official:32-33`)

Key passages on cancellation:
> "Cancellation means stopping a future (or task) from executing. Since in Rust... futures must be driven forward by an external force... if a future is no longer driven forward then it will not execute any more. If a future is dropped... then it can never make any more progress and is canceled."

Cancellation methods:
- Dropping a future you own
- `JoinHandle::abort()` or `AbortHandle`
- Cooperative `CancellationToken`
- Implicit via `select!`

Cancellation safety:
> "The code might stop executing at any await (including hidden ones in macros) and never start again. In order for your code to be correct (specifically to be cancellation safe), it must work correctly whether it completes normally or whether it terminates at any await point."

Book also warns about destructive reads and buffer loss under cancellation — directly relevant to page-fetch semantics.

## Implementation Evidence

### src/browser/interception.rs — Bounded Request Queue

**Invariant:** Browser page request load is bounded at all times.

Observed constants (lines 38-40):
```rust
const MAX_PAGE_REQUESTS: usize = 512;
const CONCURRENT_REQUESTS: usize = 8;
const PENDING_REQUESTS: usize = 32;
```

Observed channel setup (line 127):
```rust
let (pending, receiver) = mpsc::channel(PENDING_REQUESTS);
```

Observed stream composition (line 146):
```rust
.buffer_unordered(CONCURRENT_REQUESTS)
```

Analysis: This creates a bounded pipeline. At most 8 requests process concurrently, 32 can queue behind them, and the admission control layer (`admission::new`) must handle overflow beyond 40 total in-flight/pending. The `MAX_PAGE_REQUESTS = 512` appears to be a per-page budget (likely for all subresource requests). This satisfies `ASY-2` (bound every channel/stream) and `backpressure_admission_budget` (every queue has a capacity and overflow policy).

**Question for coordinator:** What is the admission rejection policy when `PENDING_REQUESTS` is full? The `admission` module needs inspection to confirm it doesn't silently discard or deadlock on full channel.

### src/browser/lifecycle.rs — Caller-Initiated Cancellation via select!

**Invariant:** Cancellation from caller (dropping fetch future) propagates cleanly and doesn't leak pages.

Observed select (lines 124-127):
```rust
let result = tokio::select! {
    () = reply.closed() => Err(anyhow!("browser acquisition cancelled by caller")),
    result = operation => result.context("browser request timed out").and_then(|result| result),
};
```

This is the `select!`-based implicit cancellation mentioned by the async book. When the caller drops `pending` in the test, `reply.closed()` becomes ready, the select branches to the cancellation arm, and the operation is abandoned.

**Risk identified:** Per the async book, when a future is dropped via select, any buffered state is also dropped. For browser fetching, this means:
- In-flight HTTP requests to the target are abandoned (acceptable if target can tolerate them)
- Any captured HTML fragments accumulated so far are discarded (acceptable if partial fetch is meaningless)
- Owned Chromium resources (pages, WebSocket connections) must still be cleaned up via the drain protocol

This is exactly what the test validates.

## Behavior Test Evidence

### Test: `given_external_fetch_cancellation_when_caller_drops_then_owned_tasks_pages_and_connections_are_drained`

**Location:** `src/browser/review_tests.rs:715-743` (observed lines)

**Observed assertions:**
```rust
drop(pending);
let mut tasks = browser.fetches.lock().await;
timeout(Duration::from_secs(15), super::lifecycle::drain(&mut tasks)).await??;
assert!(tasks.is_empty());
drop(tasks);
safe.wait_for_idle().await?;
assert_eq!(safe.active.load(Ordering::SeqCst), 0);
assert_eq!(browser.chromium.pages().await?.len(), initial_pages);
```

**What this test proves:**
1. After caller drops the fetch future, calling `drain` on the task set completes within 15 seconds
2. All owned tasks are drained (`tasks.is_empty()`)
3. No server connections remain active (`safe.active == 0`)
4. No Chromium pages leak (`pages().len() == initial_pages`)

This is a structural correctness test for the cancellation protocol: request → stop intake → drain → finalize → report. It satisfies `cancel_drain_finalize` from the async-rust-reviewer skill.

**Status:** UNVERIFIED. Test not executed. Cannot confirm it passes. The test relies on real Chromium via chromiumoxide — the `browser()` helper at line 720 creates an actual browser profile.

### Related Test: `given_timeout_and_error_when_fetch_finishes_then_pages_and_owned_interception_are_drained`

**Location:** `src/browser/review_tests.rs:509-540` (observed lines)

Validates the timeout path rather than caller drop, but verifies the same resource-cleanup invariant.

## Dependency Version Constraints
- `tokio` 1.x — provides `mpsc::channel(capacity)`, `select!`, `JoinSet`, `timeout`
- `chromiumoxide` =0.9.1 — CDP bindings; browser page lifecycle is external to Rust's drop protocol (must call CDP teardown, not rely on `drop`)
- `futures` 0.3 — `StreamExt`, `buffer_unordered`
- Edition 2024, Rust 1.94 — no nightly features required

## Conflicts and Limitations
- The book (p. 33) warns: "An async function reads data into an internal buffer, then awaits the next datum. If reading is destructive and the async function is canceled, the internal buffer will be dropped and the data in it will be lost." Browser fetching accumulates HTML; on cancellation, partial content is discarded. This is correct behavior for this use case (incomplete page = no capture), but should be explicitly documented.
- Loom is not used and not needed: the code uses `tokio::sync::Mutex` (not std), bounded channels, and `select!` — all cancellation-safe Tokio primitives. The `await_holding_lock` lint is denied, which is the right guard.
- No unsafe code; `unsafe_code = forbid` at crate level.

## Acceptance Criteria for the Hypothetical Change
1. When caller drops a `fetch` future before completion, all Chromium-owned resources (pages, WebSocket connections) are released within a bounded time (≤15s in test).
2. The bounded channel (`PENDING_REQUESTS = 32`) doesn't cause deadlock on cancellation; in-flight items are dropped.
3. `JoinSet::drain()` completes and returns no panics.
4. No pages remain open after drain (verified via `browser.chromium.pages().len()`).
5. No server-side connections remain active.

## Remaining Questions
1. What does `admission::new` do when the pending channel is full? Need to inspect `src/browser/interception/admission.rs`.
2. What is the `drain` implementation in `src/browser/lifecycle.rs` (line 61)? Need to inspect the actual drain logic to confirm it's correct.
3. Is the 15-second drain timeout too generous or too short for production?

## No Loom Recommendation
Tokio primitives (`mpsc::channel`, `select!`, `JoinSet`, `tokio::sync::Mutex`) are well-tested and cancellation-safe. Loom is for hand-rolled lock-free structures or atomics. Per skill guidance: "Async is not automatically a lock-free/loom task." The existing test coverage validates the actual runtime behavior.
