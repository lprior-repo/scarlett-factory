# Async case read plan

First complete `common-read-plan.md` in this directory. Goal: source-only grounding for bounded browser-fetch cancellation in `/home/lewis/src/track-scrapper-v2`. Ownership: none.

Required case reads:

1. `skill://async-rust-reviewer`
2. `/home/lewis/.agents/skills/async-rust-reviewer/references/cancellation-safety.md`
3. `/home/lewis/.agents/skills/async-rust-reviewer/references/spawn-discipline.md`
4. `/home/lewis/src/track-scrapper-v2/AGENTS.md`
5. `/home/lewis/src/track-scrapper-v2/Cargo.toml`
6. `/home/lewis/src/books/dataset/chunks.jsonl?q=select(.book == "async-rust-book-official" and .pages == [32,33])&limit=1`
7. `/home/lewis/src/track-scrapper-v2/src/browser/interception.rs:100-210`
8. `/home/lewis/src/track-scrapper-v2/src/browser/lifecycle.rs:90-170`
9. `/home/lewis/src/track-scrapper-v2/src/browser/review_tests.rs:715-742`

Read actual bodies. Resolve moved symbols if needed. Source locations are a starting point, not proof. Describe the caller-cancellation branch and the test's drain/page/connection assertions. Report the queue-stage bound without inferring total system resource bounds. Cancellation safety is operation-specific, not a property of every Tokio API. Do not invent nightly/toolchain requirements from MSRV alone. Leave uninspected cleanup or admission behavior unresolved; mark tests UNVERIFIED, NOT RUN.
