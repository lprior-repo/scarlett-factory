# Native retrieval observations

Observed 2026-11-12 through OMP tools. No Python, corpus rebuild, embedding service or additional retrieval binary was used. Reference repositories were read, not changed. These are source-discovery checks, not executed Rust tests.

## Corpus

- Existing `index.db` schema exposes `chunks(id, book, pages, chars, text)` and FTS fields `book, pages, text, id`; both tables reported 5,634 rows.
- Query `SELECT book,pages FROM fts WHERE fts MATCH '"cancellation" AND "safe"' ORDER BY bm25(fts) LIMIT 3` returned `async-rust-book-official` pp.32–33 and two Comprehensive Rust ranges. Native JSONL retrieval of the exact `[32,33]` record succeeded; its cancellation section discusses dropped futures, aborts, cooperative tokens, and state lost at await points.
- A broad JSONL `cancel` keyword lookup had returned introductory/table-of-contents chunks. Ranking and reading the exact passage avoided treating those matches as technical evidence.
- Query `SELECT book,pages FROM fts WHERE fts MATCH '"acquire" AND "release"' ORDER BY bm25(fts) LIMIT 3` returned `rust-atomics-and-locks` pp.87–88, 77–78 and 174–175. The exact `[87,88]` record was read. This establishes retrievability, not correctness of every extracted sentence or a target-specific memory-order proof.
- Query `SELECT book,pages FROM fts WHERE fts MATCH '"durability" AND "commit"' ORDER BY bm25(fts) LIMIT 3` returned a truncated `mini-lsm-...` title. Native JSONL `select((.book | startswith("mini-lsm-")) and .pages == [188,189])` resolved the complete identity to `mini-lsm-build-a-database-storage-engine-in-rust:188-189`. The passage distinguishes local isolation, atomic visibility, crash atomicity and durability; it also contains educational task instructions and assertions that must not override the actual target contract.
- Query `SELECT book,pages FROM fts WHERE fts MATCH '"ompgroundingmissingtermv4rimG"' LIMIT 3` returned no rows. No citation was inferred from that result.

Reproducible exact passage path:

```text
/home/lewis/src/books/dataset/chunks.jsonl?q=select(.book == "async-rust-book-official" and .pages == [32,33])&limit=1
```

## Local code

- LSP status returned `No language servers configured for this project`.
- Narrow AST pattern `mpsc::channel($$$ARGS)` in `track-scrapper-v2/src/browser` found `interception.rs:127`, `native.rs:62`, and `interception/admission.rs:34`. The initial fully qualified pattern had missed imported call forms; an empty first search was not taken as absence.
- Read the cancellation regression at `track-scrapper-v2/src/browser/review_tests.rs:715-742`: it waits until a controlled request is observed, drops the pending fetch, drains owned tasks, waits for idle connections, and checks task/page/connection state. Not run.
- Read `velvet-ballistics/crates/vb_storage/src/batch/commit.rs` and `journal_close_and_reopen_preserves_strict_data` in its batch tests. The former selects `SyncAll` and rejects aborted batches; the latter checks the complete recovered header after an orderly reopen. Neither inspection proves power-loss durability. Not run.
- `remote-source-rw/Cargo.toml` identifies the package as `target-reaper`; its differing release/features configuration prevents treating the directory name as evidence of an independent or interchangeable implementation.

## Discovery and specification checks

- `omp skill list --json` found the updated `local-gpu-coding` at `/home/lewis/.agents/skills/local-gpu-coding/SKILL.md`, source `agents:user`, visible. Raw output: `skill-discovery.json`.
- The same output resolves `holzman-rust`, `functional-rust`, `async-rust-reviewer`, `fjall` and `loom` under `.agents`, source `agents:user`.
- `jq -e` confirmed seven uniquely numbered evaluation specifications. This validates the JSON/specification count, not successful execution of all seven scenarios.
- Baseline skill, native dispatch reference and evaluation specifications were preserved in `baseline/` before changes.

Worker evaluation criteria are in `rubric.json`. No paired baseline-versus-grounded coding comparison or throughput benchmark was run.
