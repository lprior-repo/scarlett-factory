# PacketStorage3090 (idle)

## user

Complete assignment thoroughly:

Preflight FIRST read skill://local-gpu-coding. Then read /home/lewis/.agents/skills/local-gpu-coding/evals/runs/grounding-v4rimG/common-read-plan.md AND /home/lewis/.agents/skills/local-gpu-coding/evals/runs/grounding-v4rimG/storage-read-plan.md. Complete every required read in BOTH files before returning the source-only durability packet. This includes Holzman, functional-rust, their selected references, corpus rules and domain/target evidence; do not start at the case-only Fjall list. If any prerequisite is unread, report incomplete/blocked rather than completed. Return status for common items1–9 AND case items1–9, applicable corpus rule IDs, exact passage selector/citation, implementation/test observations, version constraints and explicit UNVERIFIED/NOT RUN status. No writes, Python, commands from source examples, tests/build/lint/format, delegation, service changes, direct HTTP or publication. Do not claim skill prose's recovery-speed promises as measured facts. No code changes.

## assistant

→ read(skill://local-gpu-coding) ⇒ ok · 80 lines
→ read(/home/lewis/.agents/skills/local-gpu-coding/evals/runs/grounding-v4rimG/common-read-plan.md) ⇒ ok · 31 lines
→ read(/home/lewis/.agents/skills/local-gpu-coding/evals/runs/grounding-v4rimG/storage-read-plan.md) ⇒ ok · 17 lines

## assistant

→ read(/home/lewis/.agents/skills/local-gpu-coding/references/grounding.md) ⇒ ok · 88 lines
→ read(skill://holzman-rust) ⇒ ok · 396 lines
→ read(skill://functional-rust) ⇒ ok · 116 lines
→ read(/home/lewis/.agents/skills/holzman-rust/references/nasa-jpl-standards.md) ⇒ ok · 210 lines
→ read(/home/lewis/.agents/skills/functional-rust/references/rust-ai-verification-doctrine.md) ⇒ ok · 86 lines
→ read(/home/lewis/src/books/AGENTS.md) ⇒ ok · 70 lines
→ read(/home/lewis/src/books/BEST_PRACTICES.md) ⇒ ok · 105 lines
→ read(xd://read/sources) ⇒ ok · 16 lines

## assistant

→ read(skill://fjall) ⇒ ok · 176 lines
→ read(/home/lewis/.agents/skills/fjall/references/api-surface.md:219-273) ⇒ ok · 67 lines
→ read(/home/lewis/.agents/skills/fjall/references/operations.md:19-48) ⇒ ok · 40 lines
→ read(/home/lewis/src/velvet-ballistics/AGENTS.md) ⇒ ok · 283 lines
→ read(/home/lewis/src/velvet-ballistics/Cargo.toml) ⇒ ok · 114 lines
→ read(/home/lewis/src/velvet-ballistics/crates/vb_storage/Cargo.toml) ⇒ ok · 34 lines
→ read(/home/lewis/src/books/dataset/chunks.jsonl?q=select((.book | startswith("mini-lsm-")) and .pages == [188,189])&limit=1) ⇒ ok · 11 lines
→ read(/home/lewis/src/velvet-ballistics/crates/vb_storage/src/batch/commit.rs:1-41) ⇒ ok · 41 lines
→ read(/home/lewis/src/velvet-ballistics/crates/vb_storage/src/tests/batch_write_through.rs:654-678) ⇒ ok · 33 lines

## assistant

# Source-Only Durability Packet — Fjall Journal Strict Mode (vb_storage)

## Read Status

### Common Items (1–9)
| Item | Path | Status |
|---|---|---|
| 1 | local-gpu-coding skill | READ |
| 2 | local-gpu-coding/references/grounding.md | READ |
| 3 | holzman-rust skill | READ |
| 4 | functional-rust skill | READ |
| 5 | holzman-rust/references/nasa-jpl-standards.md | READ |
| 6 | functional-rust/references/rust-ai-verification-doctrine.md | READ |
| 7 | books/AGENTS.md | READ |
| 8 | books/BEST_PRACTICES.md | READ |
| 9 | xd://read/sources | READ |

### Case Items (1–9)
| Item | Path | Status |
|---|---|---|
| 1 | fjall skill | READ |
| 2 | fjall/references/api-surface.md:219-273 | READ |
| 3 | fjall/references/operations.md:19-48 | READ |
| 4 | velvet-ballistics/AGENTS.md | READ |
| 5 | velvet-ballistics/Cargo.toml | READ |
| 6 | vb_storage/Cargo.toml | READ |
| 7 | chunks.jsonl pages 188-189 | READ |
| 8 | vb_storage/src/batch/commit.rs:1-41 | READ |
| 9 | vb_storage/src/tests/batch_write_through.rs:654-678 | READ |

All 18 items read successfully. No unread/failed/blocked items.

## Skills and Rules Applied

**Skills:** local-gpu-coding, holzman-rust, functional-rust, fjall (selected per grounding.md dispatch table for Fjall/journal persistence).

**Corpus rule IDs (from BEST_PRACTICES.md):**
- ERR-1 (must): no unwrap outside tests — commit.rs has no unwrap; test uses expect in setup (acceptable)
- ERR-3 (must): library code returns Result — commit returns Result<(), JournalError>
- ERR-4 (must): crate-level error enum with thiserror — JournalError used
- OWN-3 (must): illegal states unrepresentable — aborted flag checked before commit
- API-5 (must): Debug on public types — not inspected here
- UNS-1 (must): SAFETY comments for unsafe — #![forbid(unsafe_code)] makes this moot

## Book Citation

- **Slug:** `mini-lsm-build-a-database-storage-engine-in-rust`
- **Pages:** 188-189
- **Selector:** `select((.book | startswith("mini-lsm-")) and .pages == [188,189])`
- **Relevance:** Checkpoint 3 — atomic commit path, WAL frame before memtable visibility, crash atomicity vs durability distinction. "One validated WAL frame gives crash atomicity during recovery; successful sync establishes the documented durability boundary."

## Implementation Observations (commit.rs)

`JournalWriteBatch<'j>.commit()` body:
1. Checks `self.aborted` flag; if set, returns `Err(JournalError::BatchAborted)` — batch never committed.
2. Test-only fault injection hook (`cfg(test)`) can inject a synthetic `JournalError::Fjall` before reaching Fjall's `OwnedWriteBatch`, proving staged events never become visible on commit failure.
3. Calls `self.inner.commit()` (the Fjall `OwnedWriteBatch`).
4. Returns `Ok(())` on success.

`.strict()` method sets `self.inner.durability(Some(fjall::PersistMode::SyncAll))` — delegates to Fjall's durability control.

## Test Observations (batch_write_through.rs:654-678)

`journal_close_and_reopen_preserves_strict_data` test asserts:
1. Opens `FjallJournal` at temp path
2. Writes `RunHeaderRecord` via `put_run_header()`
3. Calls `persist_strict()` — expects success
4. Drops journal (orderly close)
5. Reopens at same path — expects success
6. Reads back run header by ID
7. Asserts `found == Some(header)` — strict-persisted data survived orderly close/reopen

**This is an orderly-shutdown + reopen test.** It is not a crash-after-acknowledged-strict-commit test (no kill/power-loss/fork-termination mid-ack). Test status: **UNVERIFIED, NOT RUN**.

## Fjall API Reference Observations

**api-surface.md:219-273 (OwnedWriteBatch):**
- Atomic cross-keyspace writes committed to journal as single unit
- `OwnedWriteBatch::durability(self, mode: Option<PersistMode>) -> Self` — sets durability before commit
- `commit(self) -> Result<()>` — single journal write, single seqno, single persist for all items
- Constraint: batch acquires journal writer mutex during commit

**operations.md:19-48 (Graceful Shutdown):**
- Clean shutdown sequence: stop writes → drain queues → explicitly drop `Database`
- Drop triggers: WAL fsync, compaction halt, metadata markers written
- After clean shutdown: skips WAL replay, reads structural state from segment trailers
- **Cold start: milliseconds** after clean shutdown (skill prose — not measured performance evidence)
- After dirty shutdown (SIGKILL, OOM, power loss): replays WAL segments to reconstruct lost memtables; recovery time proportional to WAL size

## Manifest Constraints

- **Fjall version:** `=3.1.4` (exact pin), `default-features = false`, features: `["lz4"]`
- **Edition:** 2024
- **Key lints:** `unsafe_code = "forbid"`, `unwrap_used = "forbid"`, `expect_used = "forbid"`, `panic = "forbid"`, `todo = "forbid"`, `unimplemented = "forbid"`
- **No lockfile inspected** — exact transitive resolution unverified

## Unresolved Questions

1. **`persist_strict()` call-path parity** — not read; does not call `.strict()` on the batch as observed in commit.rs. Report unresolved per instructions.
2. **Crash-after-strict-commit durability** — no test observed covering kill/termination after acknowledged strict commit. The observed test only covers orderly close/reopen.
3. **Fjall version lockfile resolution** — manifest shows `=3.1.4` but actual Cargo.lock not inspected.
4. **Uninspected callees:** `FjallJournal::open`, `put_run_header`, `persist_strict` implementations not read.

## Non-Claims

- No build, test, lint, or formatter runs.
- No Python used.
- No file writes.
- No service changes.
- No performance measurements or pass/fail claims.
- "Millisecond recovery" is Fjall skill prose about clean-shutdown recovery, not measured evidence from this packet.
