# GroundStorage3090 (parked)

## user

Complete assignment thoroughly:

# Target
Prepare grounding for a hypothetical strict Fjall journal durability change in /home/lewis/src/velvet-ballistics. Write ownership: none. Discover/read applicable target instructions and relevant manifest constraints; this is not a bead claim or implementation task.
# Evidence
Select the actual storage specialist skill. Native FTS query durability AND commit gives mini-lsm book hits whose title is truncated in the SQLite display. Resolve full metadata with native dataset/chunks.jsonl filtering for .book starting with mini-lsm- and .pages == [188,189], then read that passage; no guessed slug. Candidate implementation: crates/vb_storage/src/batch/commit.rs, JournalWriteBatch::strict and commit. Candidate test: crates/vb_storage/src/tests/batch_write_through.rs, journal_close_and_reopen_preserves_strict_data, observed lines654-678. Read bodies and actual Fjall dependency version.
# Acceptance
Cite the full book slug and source pages; state what the strict commit code does and what the orderly reopen test asserts. Explicitly distinguish that from power-loss/crash durability proof. Mark the test unverified and flag version/applicability limits. Return a compact packet, no code changes or tests.

## assistant

→ read(/home/lewis/.agents/skills/local-gpu-coding/SKILL.md) ⇒ ok · 78 lines
→ read(/home/lewis/.agents/skills/local-gpu-coding/references/grounding.md) ⇒ ok · 79 lines
→ read(/home/lewis/src/books/AGENTS.md) ⇒ ok · 70 lines
→ read(/home/lewis/src/books/BEST_PRACTICES.md) ⇒ ok · 105 lines
→ read(skill://holzman-rust) ⇒ ok · 396 lines
→ read(skill://functional-rust) ⇒ ok · 116 lines
→ read(skill://fjall) ⇒ ok · 176 lines

## assistant

→ read(/home/lewis/src/books/index.db?q=SELECT book,pages FROM fts WHERE fts MATCH '"durability" AND "commit"' ORDER BY bm25(f…) ⇒ ok · 5 lines
→ read(/home/lewis/src/velvet-ballistics/crates/vb_storage/src/batch/commit.rs) ⇒ ok · 41 lines
→ read(/home/lewis/src/velvet-ballistics/crates/vb_storage/src/tests/batch_write_through.rs) ⇒ ok · 151 lines
→ bash(grep -r 'fjall' /home/lewis/src/velvet-ballistics/Cargo.toml /home/lewis/src/velvet-ballistics/crates/*/Cargo.toml 2>/d…) ⇒ ok · 6 lines

## assistant

→ read(/home/lewis/src/books/dataset/chunks.jsonl?q=select((.book | startswith("mini-lsm-")) and .pages == [188,189])&limit=1) ⇒ ok · 11 lines
→ read(/home/lewis/src/velvet-ballistics/crates/vb_storage/src/tests/batch_write_through.rs:654-678) ⇒ ok · 33 lines

## assistant

# Grounding Packet: Fjall Strict Journal Durability

## Skills Loaded
- `skill://local-gpu-coding` (coordinator protocol)
- `skill://holzman-rust` (Power of Ten + performance doctrine)
- `skill://functional-rust` (zero-panic, Data-Calc-Actions)
- `skill://fjall` (storage specialist: LSM internals, V3 API, durability patterns)

## Book Evidence
- **Full slug**: `mini-lsm-build-a-database-storage-engine-in-rust`
- **Source pages**: 188-189
- **Chunk ID**: `mini-lsm-build-a-database-storage-engine-in-rust:188-189`
- **Query path**: FTS `'"durability" AND "commit"'` → truncated SQLite preview → JSONL predicate `startswith("mini-lsm-") and .pages == [188,189]`
- **Relevant claim**: "successful sync establishes the documented durability boundary" — distinguishes atomic visibility (WAL + memtable install), crash atomicity (validated WAL frame), and durability (successful sync) as separate claims.

## Implementation
- **Path**: `/home/lewis/src/velvet-ballistics/crates/vb_storage/src/batch/commit.rs`
- **`JournalWriteBatch::strict()`**: Sets `fjall::PersistMode::SyncAll` durability on the inner Fjall `OwnedWriteBatch`.
- **`JournalWriteBatch::commit()`**: Returns `BatchAborted` if staging failed; otherwise calls `self.inner.commit()?` for atomic commit through Fjall's batch path.

## Behavior Test
- **Path**: `/home/lewis/src/velvet-ballistics/crates/vb_storage/src/tests/batch_write_through.rs`
- **Test**: `journal_close_and_reopen_preserves_strict_data` (observed lines 654-678)
- **What it asserts**: Opens journal → writes `RunHeaderRecord` → calls `persist_strict()` → drops journal (close) → reopens → reads back header via `run_header(run)` → asserts `found == Some(header)`.
- **Run status**: **Unverified** (not executed; source inspection only).

## Durability Distinction
- **What the test proves**: Orderly reopen durability — data written with strict persistence survives explicit close and reopen.
- **What it does NOT prove**: Power-loss/crash durability — abrupt process termination without `persist_strict()` or close is not tested. The Fjall `SyncAll` mode should fsync, but the test exercises the close/reopen code path, not a true crash scenario (kill -9, power off, torn WAL).
- Book p. 188 explicitly separates these: "one validated WAL frame gives crash atomicity... successful sync establishes the documented durability boundary" — crash atomicity ≠ durability.

## Dependency Version
- **Fjall**: `=3.1.4` (pinned in workspace `Cargo.toml`)
- Features: `lz4` compression; default-features disabled
- V3 terminology applies: `Database`, `Keyspace`, `OwnedWriteBatch`, `PersistMode::SyncAll`

## Limits & Conflicts
- Test uses `expect()` calls, violating `no_unwrap_anywhere` (functional-rust) — acceptable for tests per functional-rust's source-vs-test bifurcation rule.
- `persist_strict()` method exists on the journal but the test uses it rather than the batch `.strict()` chain; both paths should invoke `SyncAll`.
- No power-loss or WAL-corruption recovery test found in the examined range.
