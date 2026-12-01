# Storage case read plan

First complete `common-read-plan.md` in this directory. Goal: source-only grounding for strict Fjall journal durability in `/home/lewis/src/velvet-ballistics`. Ownership: none; this is not a bead claim or implementation task.

Required case reads:

1. `skill://fjall`
2. `/home/lewis/.agents/skills/fjall/references/api-surface.md:219-273`
3. `/home/lewis/.agents/skills/fjall/references/operations.md:19-48`
4. `/home/lewis/src/velvet-ballistics/AGENTS.md`
5. `/home/lewis/src/velvet-ballistics/Cargo.toml`
6. `/home/lewis/src/velvet-ballistics/crates/vb_storage/Cargo.toml`
7. `/home/lewis/src/books/dataset/chunks.jsonl?q=select((.book | startswith("mini-lsm-")) and .pages == [188,189])&limit=1`
8. `/home/lewis/src/velvet-ballistics/crates/vb_storage/src/batch/commit.rs:1-41`
9. `/home/lewis/src/velvet-ballistics/crates/vb_storage/src/tests/batch_write_through.rs:654-678`

Cite the full returned book slug and pages 188-189. Describe the batch strict/commit bodies and what the orderly reopen test asserts, not what an unrun test proves. This test is not a crash-after-acknowledged-strict-commit test. Do not infer persist_strict() call-path parity without reading its implementation; report it unresolved instead. Report actual corpus rule IDs and exact Fjall manifest constraint/features. Skill prose about millisecond recovery is not measured performance evidence. Mark tests UNVERIFIED, NOT RUN.
