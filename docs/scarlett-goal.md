# Scarlett goal

## Objective
Build Scarlett into a complete native Rust workflow platform in github.com/lprior-repo/scarlett-factory: full RunApi API and UI behaviour, full AgentApi API and UI behaviour, one checked workflow engine with durable execution, TigerStyle code quality enforced by Titania, and performance close to hardware. Resolve all known issues along the way.

Authorities, in order: the user's messages; docs/superpowers/specs/2026-12-24-scarlett-factory-design.md; every other file in the repository's docs/ (including docs/native-workflow-goals.md and docs/workflow-yaml.md); https://docs.run_api.sh/api-reference/overview with all endpoints under it; https://docs.example.com/reference with all entries. Upstream behaviour is pinned to AgentApi fa6d89490e8eb6451d329397271e4d48269b37a0 and RunApi a5cf0f89c61b81b16d0ccb812c5a8d982ca1e3c8. Conflicts between authorities are recorded and raised, never settled silently.

## Success criteria
1. Parity ledger: a committed ledger has one row for every requirement in the docs, every RunApi endpoint, every AgentApi reference entry, every screen in both upstream UIs, and every upstream workflow test (625 AgentApi and 285 RunApi sites at the pinned revisions). Each row names a passing Scarlett test, or an exclusion the user explicitly approved. Zero rows are pending, partial or defect.
2. Tests: the full workspace test suite passes, ignored tests included, on a disposable PostgreSQL. Any test that cannot run because of a missing external asset is listed with the asset name and approved by the user.
3. Titania: all ten release lanes pass across the workspace and the judge step accepts, with no weakened policy, blanket allow, or deleted or ignored test.
4. End to end: every API endpoint and UI screen in the ledger is exercised against a running release build. UI flows are driven in a real browser with screenshots. Crash, restart, cancellation, lost acknowledgement and stale-owner cases are included.
5. LLM judge: for every issue and ledger row, a model that did not write the change reviews the requirement, diff and run evidence and returns pass. The judge adds to the deterministic checks and never replaces them.
6. Performance: p99 is under 1 ms for each single operation (one engine step, one API read, one durable write on local PostgreSQL), measured in release builds on this workstation, excluding model calls and the work a step itself performs. Durability settings are not weakened to reach this.
7. Issues and PRs: every open issue is resolved with evidence. Every open PR is integrated or listed with the reason it was not.
8. Delivery: the verified result is on main and the checks above pass at that exact commit.

## Verification
- `cargo test --locked --workspace --no-fail-fast -- --include-ignored` inside the disposable PostgreSQL lab.
- All ten `titania-check run-lane` lanes, then the judge step, following skill://titania, on a clean checkout of the delivered commit.
- A Rust ledger checker in the repository that exits 0 only when every row has an existing, passing test or an approved exclusion, and when row counts match the pinned sources.
- Rust end-to-end and browser suites against the release binary, with saved evidence.
- A committed Rust benchmark that prints p50, p95 and p99 per operation and exits nonzero when a limit is missed.
- Review of each diff before integration. Worker claims are not evidence.

## Boundaries
- Allowed without asking: worktrees under ~/src/isoloated, all repository code and docs, commits, pushing branches, opening and updating PRs, and merging to main once the checks for that change pass.
- Workers: swarms of 100 to 300 where the work is truly independent, mainly on ai-deals/auto, the 5090 and the 3090. Sonnet, Opus and ChatGPT 6.3 Astra for review and harder work. This user instruction supersedes the 70-worker ceiling in AGENTS.md. One owner per file.
- All new code is Rust. Never put secrets in prompts, logs, commits or reports.
- Never touch: uncommitted work in ~/src/Scarlett, the PostgreSQL on port 5432, other projects, or global rig settings.
- Ask first: force-pushing, deleting data or branches not created by this work, production deployment, and weakening any check.

## Stop conditions
- No spend cap.
- An issue that fails 5 fix attempts is parked and reported, and other work continues.
- Stop and report after 40 rounds of dispatch, review, merge and full re-check.
- Surface to the user: a conflict between authorities, a proposed exclusion, an action under "Ask first", a durable write limit that the disk itself cannot meet (with measurements), or no remaining work that can proceed.
- Complete only when all eight success criteria are verified on the same commit.

## Later rulings

These came after the objective above and take precedence where they differ.

- Implementation workers run on `ai-deals/auto` only. Local GPU slots may be used for review.
- Workers only read and edit files. Code and tests are written first, then reviewed by reading, then compiled and tested together in one capped pass.
- New code carries no code comments.
- Login is out of scope for now.
- The native Makepad interface includes cost controls and cost recommendations.
