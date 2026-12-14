# Scarlett Flow Report Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A `scarlett-flow` command that prints flow time, velocity, load, dwell per phase, flow efficiency and the constraint for one Factory project, read from the stage history the Factory already stores.

**Architecture:** One standalone crate, `rust/scarlett-flow-rs`. `flow.rs` is a pure calculation over cards and boards with times in integer milliseconds. `store.rs` reads boards and cards from Postgres with three `SELECT` statements and never writes. `main.rs` is a thin `clap` command over both. Nothing in the existing port changes.

**Tech Stack:** Rust 1.97.1, edition 2024. `sqlx` 0.8 (Postgres, chrono), `chrono`, `serde`, `serde_json`, `clap`, `thiserror`, `tokio`. Tests: `proptest`, `assert_cmd`.

**Spec:** `docs/superpowers/specs/2026-12-13-scarlett-factory-design.md`, Section 5 (the four flow metrics), Section 10 (the constraint) and Section 20 (metric definitions). Roadmap: `docs/superpowers/plans/2026-12-13-scarlett-rust-00-roadmap.md`, plan A1.

## Global Constraints

- Follow `AGENTS.md`: the crate is its own package with its own committed `Cargo.lock`; no code comments of any kind (`//`, `///`, `//!`, `/* */`); no TypeScript, JavaScript, Python or shell files.
- No file outside `rust/scarlett-flow-rs/` is created or changed.
- The crate only reads Postgres. It runs `SELECT` and nothing else.
- The crate starts no programs. Its `clippy.toml` lists `std::process::Command::new` under `disallowed-methods`.
- Lints in `Cargo.toml`: `[lints.rust] unsafe_code = "forbid"`; `[lints.clippy] expect_used = "deny"`, `panic = "deny"`, `unwrap_used = "deny"`, `indexing_slicing = "deny"`, `disallowed_methods = "deny"`.
- Dependency versions use the port's style: caret majors (`"1"`, `"0.8"`, `"4"`).
- Tests that need Postgres are marked `#[ignore = "needs DATABASE_URL"]`. Everything else runs with no database.
- Every behaviour has a clause id `SPEC-NNN`; the tests that prove it are named `spec_NNN_<what_it_proves>`.
- Gate, run from the repository root:
  - `cargo test --locked --manifest-path rust/scarlett-flow-rs/Cargo.toml`
  - `cargo clippy --locked --all-targets --manifest-path rust/scarlett-flow-rs/Cargo.toml -- -D warnings`
  - `cargo fmt --manifest-path rust/scarlett-flow-rs/Cargo.toml --check`
- Database tests in this container: `DATABASE_URL=postgres://factory:factory@localhost:5432/factory cargo test --locked --manifest-path rust/scarlett-flow-rs/Cargo.toml -- --include-ignored`.
- Commit after each task on the current branch. Do not push.

## Spec Clauses

| Id | Clause |
|---|---|
| SPEC-101 | A card is completed when it first enters its board's completed phase. Velocity counts cards completed inside the window, in total and by card kind. |
| SPEC-102 | Flow time runs from a card's first entry into a working phase to its completion. The report gives the nearest-rank 50th and 85th percentiles. |
| SPEC-103 | Dwell per phase is the time cards spent in that phase inside the window. The constraint is the non-terminal phase with the largest dwell. |
| SPEC-104 | Load per phase is the number of cards sitting in that non-terminal phase at the end of the window. |
| SPEC-105 | Flow efficiency is working-phase time divided by flow time, over the cards completed in the window. It is an upper bound: time spent queued inside a working phase counts as work until run events exist (roadmap plan A2). |
| SPEC-106 | The calculation is total: any input gives non-negative durations and an efficiency inside 0 to 1, and the order of the input does not change the result. |
| SPEC-107 | The reader returns boards and cards for one organisation and project, skips tombstoned cards, and lists a card with unreadable history as malformed without failing the report. |
| SPEC-108 | The command exits 0 on success, 2 on a usage error and 3 when the database is unreachable, and never prints a password. |

## Review Focus

1. **A card sent backwards** (review returns it to `intake`, then it is built again). Expected: both visits to a phase add to its dwell; the completion time is the first entry into `done`; resting time lowers efficiency. Test in Task 1.
2. **History with a missing `exitedAt` in the middle, or entries out of order.** Expected: the stay ends where the next one starts; never a negative duration. Test in Task 1.
3. **A card whose history is not the expected JSON** (old rows, hand edits). Expected: the report still prints and names the card under "malformed". Test in Task 2.
4. **A project with no stored board phases.** Expected: the built-in Work board is used. Test in Task 2.
5. **Database down or wrong password.** Expected: one line naming host, port and database, exit code 3, no password. Test in Task 3.

## File Structure

```
rust/scarlett-flow-rs/
  Cargo.toml  Cargo.lock  clippy.toml
  src/lib.rs        re-exports
  src/flow.rs       pure calculation
  src/store.rs      Postgres reader
  src/render.rs     text and JSON output
  src/main.rs       clap command
  tests/spec_flow.rs
  tests/spec_store.rs
  tests/spec_cli.rs
  tests/fixtures/schema.sql
```

Each test file starts with `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]`.

---

### Task 1: The crate and the pure flow calculation

**Files:**
- Create: `rust/scarlett-flow-rs/Cargo.toml`, `clippy.toml`, `src/lib.rs`, `src/flow.rs`
- Test: `rust/scarlett-flow-rs/tests/spec_flow.rs`

**Interfaces:**
- Consumes: nothing.
- Produces (re-exported from `scarlett_flow_rs`):
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)] #[serde(rename_all = "lowercase")] pub enum PhaseKind { Resting, Working, Terminal }` with `pub fn parse(s: &str) -> Option<PhaseKind>` (`"resting"`, `"working"`, `"terminal"`)
  - `#[derive(Debug, Clone, PartialEq)] pub struct Phase { pub key: String, pub kind: PhaseKind }`
  - `#[derive(Debug, Clone, PartialEq)] pub struct Board { pub key: String, pub phases: Vec<Phase> }` (phases in board order) with `pub fn completed_phase(&self) -> Option<&str>`
  - `#[derive(Debug, Clone, PartialEq)] pub struct Stay { pub stage: String, pub entered_ms: i64, pub exited_ms: Option<i64> }`
  - `#[derive(Debug, Clone, PartialEq)] pub struct Card { pub id: String, pub board: String, pub kind: Option<String>, pub history: Vec<Stay> }`
  - `#[derive(Debug, Clone, Copy, PartialEq, Serialize)] pub struct Window { pub since_ms: i64, pub until_ms: i64 }`
  - `#[derive(Debug, Clone, PartialEq, Serialize)] pub struct PhaseFlow { pub key: String, pub kind: PhaseKind, pub load: u32, pub dwell_ms: i64 }`
  - `#[derive(Debug, Clone, PartialEq, Serialize)] pub struct BoardFlow { pub board: String, pub completed: u32, pub completed_by_kind: BTreeMap<String, u32>, pub flow_time_p50_ms: Option<i64>, pub flow_time_p85_ms: Option<i64>, pub efficiency: Option<f64>, pub phases: Vec<PhaseFlow>, pub constraint: Option<String> }`
  - `#[derive(Debug, Clone, PartialEq, Serialize)] pub struct FlowReport { pub window: Window, pub boards: Vec<BoardFlow>, pub unknown_board_cards: u32 }`
  - `pub fn compute_flow(boards: &[Board], cards: &[Card], window: Window) -> FlowReport`

The algorithm (the signature and tests do not fix it, so it is fixed here):

1. `Board::completed_phase`: if the board key is `work` and it has terminal phases `done` and `canceled`, the answer is `done`. Otherwise it is the first terminal phase, or `None`. (Same rule as `rust/parity/factory-intake-registry.rs`.)
2. A card whose `board` matches no board adds 1 to `unknown_board_cards` and is otherwise ignored. Output boards keep the input order of `boards`; within a board, cards are processed in ascending `id` order.
3. Per card: drop stays whose `stage` is not a phase of the board and stays with `entered_ms > until_ms`. Sort the rest by `entered_ms`, then by `stage`, then by `exited_ms`. A stay ends at its `exited_ms` if present, otherwise at the next stay's `entered_ms`, otherwise at `until_ms`. An end earlier than the start is moved to the start.
4. `completed_at` is the `entered_ms` of the card's first stay in the completed phase. The card is completed in the window when `since_ms <= completed_at <= until_ms`. `completed` counts those cards; `completed_by_kind` counts them by `kind`, using the key `untyped` when `kind` is `None`.
5. `flow_start` is the `entered_ms` of the card's first stay in a working phase. For a card completed in the window with `flow_start <= completed_at`, flow time is `completed_at - flow_start`. The two percentiles are nearest-rank over those values: sort ascending, take index `ceil(p * n) - 1`. Both are `None` when there are none.
6. `efficiency` is, over those same cards, the sum of each working stay clipped to `flow_start..completed_at`, divided by the sum of the flow times, clamped to `0.0..=1.0`. `None` when the divisor is 0.
7. `dwell_ms` of a resting or working phase is the sum, over the board's cards, of every stay in it clipped to `since_ms..until_ms`. `dwell_ms` of a terminal phase is 0.
8. `load` of a resting or working phase is the number of cards whose last stay (after rule 3) is in that phase. `load` of a terminal phase is 0.
9. `constraint` is the resting or working phase with the largest `dwell_ms`; on a tie, the earlier phase in board order; `None` when every dwell is 0.

- [ ] **Step 1: Write `Cargo.toml` and `clippy.toml`**

```toml
[package]
name = "scarlett-flow-rs"
version = "0.1.0"
edition = "2024"
publish = false

[lib]
path = "src/lib.rs"

[[bin]]
name = "scarlett-flow"
path = "src/main.rs"

[dependencies]
chrono = { version = "0.4", default-features = false, features = ["std", "clock"] }
clap = { version = "4", features = ["derive", "env"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
sqlx = { version = "0.8", default-features = false, features = ["chrono", "json", "postgres", "runtime-tokio"] }
thiserror = "2"
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }

[dev-dependencies]
assert_cmd = "2"
proptest = "1"
sqlx = { version = "0.8", default-features = false, features = ["chrono", "json", "macros", "migrate", "postgres", "runtime-tokio"] }
url = "2"

[lints.rust]
unsafe_code = "forbid"

[lints.clippy]
disallowed_methods = "deny"
expect_used = "deny"
indexing_slicing = "deny"
panic = "deny"
unwrap_used = "deny"
```

`clippy.toml`:

```toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-panic-in-tests = true
allow-indexing-slicing-in-tests = true
disallowed-methods = [
  { path = "std::process::Command::new", reason = "Scarlett never runs a shell or starts a program" },
]
```

For this task `src/main.rs` is `fn main() {}` so the manifest builds; Task 3 replaces it.

- [ ] **Step 2: Write the failing tests in `tests/spec_flow.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use proptest::prelude::*;
use scarlett_flow_rs::*;

const S: i64 = 1000;

fn work() -> Board {
    let p = |key: &str, kind| Phase { key: key.to_owned(), kind };
    Board {
        key: "work".to_owned(),
        phases: vec![
            p("intake", PhaseKind::Resting),
            p("triage", PhaseKind::Working),
            p("planning", PhaseKind::Working),
            p("execute", PhaseKind::Working),
            p("pr-review", PhaseKind::Working),
            p("done", PhaseKind::Terminal),
            p("canceled", PhaseKind::Terminal),
        ],
    }
}

fn stay(stage: &str, entered_s: i64, exited_s: Option<i64>) -> Stay {
    Stay { stage: stage.to_owned(), entered_ms: entered_s * S, exited_ms: exited_s.map(|s| s * S) }
}

fn card(id: &str, kind: Option<&str>, history: Vec<Stay>) -> Card {
    Card { id: id.to_owned(), board: "work".to_owned(), kind: kind.map(str::to_owned), history }
}

fn win() -> Window {
    Window { since_ms: -3600 * S, until_ms: 2000 * S }
}

fn phase<'a>(b: &'a BoardFlow, key: &str) -> &'a PhaseFlow {
    b.phases.iter().find(|p| p.key == key).unwrap()
}

fn example() -> Vec<Card> {
    vec![
        card("a", Some("feature"), vec![
            stay("intake", 0, Some(100)),
            stay("triage", 100, Some(160)),
            stay("planning", 160, Some(400)),
            stay("execute", 400, Some(1000)),
            stay("intake", 1000, Some(1300)),
            stay("execute", 1300, Some(1500)),
            stay("pr-review", 1500, Some(1900)),
            stay("done", 1900, None),
        ]),
        card("b", None, vec![stay("intake", 50, None)]),
        card("c", Some("bug"), vec![stay("intake", 0, Some(10)), stay("execute", 10, None)]),
    ]
}

#[test]
fn spec_101_velocity_counts_cards_completed_in_the_window() {
    let r = compute_flow(&[work()], &example(), win());
    let b = &r.boards[0];
    assert_eq!((b.board.as_str(), b.completed), ("work", 1));
    assert_eq!(b.completed_by_kind.get("feature"), Some(&1));
    assert_eq!(b.completed_by_kind.len(), 1);
    let late = Window { since_ms: 1901 * S, until_ms: 2000 * S };
    assert_eq!(compute_flow(&[work()], &example(), late).boards[0].completed, 0);
}

#[test]
fn spec_101_untyped_cards_and_custom_boards() {
    let mut cards = example();
    cards[0].kind = None;
    let b = &compute_flow(&[work()], &cards, win()).boards[0];
    assert_eq!(b.completed_by_kind.get("untyped"), Some(&1));
    let custom = Board {
        key: "ops".to_owned(),
        phases: vec![
            Phase { key: "todo".to_owned(), kind: PhaseKind::Resting },
            Phase { key: "shipped".to_owned(), kind: PhaseKind::Terminal },
            Phase { key: "dropped".to_owned(), kind: PhaseKind::Terminal },
        ],
    };
    assert_eq!(custom.completed_phase(), Some("shipped"));
    assert_eq!(work().completed_phase(), Some("done"));
    assert_eq!(Board { key: "x".to_owned(), phases: vec![] }.completed_phase(), None);
}

#[test]
fn spec_102_flow_time_starts_at_the_first_working_phase() {
    let b = &compute_flow(&[work()], &example(), win()).boards[0];
    assert_eq!(b.flow_time_p50_ms, Some(1800 * S));
    assert_eq!(b.flow_time_p85_ms, Some(1800 * S));
}

#[test]
fn spec_102_percentiles_are_nearest_rank() {
    let cards: Vec<Card> = [10, 20, 30, 40]
        .into_iter()
        .enumerate()
        .map(|(i, secs)| card(&format!("k{i}"), None, vec![stay("execute", 0, Some(secs)), stay("done", secs, None)]))
        .collect();
    let b = &compute_flow(&[work()], &cards, win()).boards[0];
    assert_eq!((b.completed, b.flow_time_p50_ms, b.flow_time_p85_ms), (4, Some(20 * S), Some(40 * S)));
}

#[test]
fn spec_103_dwell_per_phase_and_the_constraint() {
    let b = &compute_flow(&[work()], &example(), win()).boards[0];
    assert_eq!(phase(b, "intake").dwell_ms, 2360 * S);
    assert_eq!(phase(b, "triage").dwell_ms, 60 * S);
    assert_eq!(phase(b, "planning").dwell_ms, 240 * S);
    assert_eq!(phase(b, "execute").dwell_ms, 2790 * S);
    assert_eq!(phase(b, "pr-review").dwell_ms, 400 * S);
    assert_eq!(phase(b, "done").dwell_ms, 0);
    assert_eq!(b.constraint.as_deref(), Some("execute"));
    let keys: Vec<&str> = b.phases.iter().map(|p| p.key.as_str()).collect();
    assert_eq!(keys, ["intake", "triage", "planning", "execute", "pr-review", "done", "canceled"]);
}

#[test]
fn spec_103_dwell_is_clipped_to_the_window_and_ties_pick_the_earlier_phase() {
    let cards = vec![card("a", None, vec![
        stay("triage", -4000, Some(-3500)),
        stay("planning", 0, Some(100)),
    ])];
    let b = &compute_flow(&[work()], &cards, win()).boards[0];
    assert_eq!(phase(b, "triage").dwell_ms, 100 * S);
    assert_eq!(phase(b, "planning").dwell_ms, 100 * S);
    assert_eq!(b.constraint.as_deref(), Some("triage"));
}

#[test]
fn spec_104_load_counts_cards_sitting_in_each_phase() {
    let b = &compute_flow(&[work()], &example(), win()).boards[0];
    assert_eq!(phase(b, "intake").load, 1);
    assert_eq!(phase(b, "execute").load, 1);
    assert_eq!(phase(b, "done").load, 0);
    assert_eq!(b.phases.iter().map(|p| p.load).sum::<u32>(), 2);
}

#[test]
fn spec_105_efficiency_is_working_time_over_flow_time() {
    let b = &compute_flow(&[work()], &example(), win()).boards[0];
    assert!((b.efficiency.unwrap() - 1500.0 / 1800.0).abs() < 1e-9);
}

#[test]
fn spec_106_empty_input_gives_zeros_and_valid_json() {
    let r = compute_flow(&[work()], &[], win());
    let b = &r.boards[0];
    assert_eq!((b.completed, b.flow_time_p50_ms, b.efficiency, b.constraint.clone()), (0, None, None, None));
    assert_eq!(b.phases.len(), 7);
    let json = serde_json::to_string(&r).unwrap();
    assert!(json.contains("\"flow_time_p50_ms\":null") && json.contains("\"kind\":\"resting\""));
    assert_eq!(compute_flow(&[], &example(), win()).unknown_board_cards, 3);
}

#[test]
fn spec_106_missing_exit_and_disorder_never_go_negative() {
    let cards = vec![card("a", None, vec![
        stay("done", 300, None),
        stay("execute", 100, None),
        stay("triage", 50, Some(20)),
        stay("ghost-phase", 0, Some(5000)),
    ])];
    let b = &compute_flow(&[work()], &cards, win()).boards[0];
    assert_eq!(phase(b, "triage").dwell_ms, 0);
    assert_eq!(phase(b, "execute").dwell_ms, 200 * S);
    assert_eq!((b.completed, b.flow_time_p50_ms), (1, Some(250 * S)));
    assert!((b.efficiency.unwrap() - 200.0 / 250.0).abs() < 1e-9);
}

fn arb_cards() -> impl Strategy<Value = Vec<Card>> {
    let stages = ["intake", "triage", "planning", "execute", "pr-review", "done", "canceled", "ghost"];
    let st = (0usize..8, -5000i64..5000, prop::option::of(-5000i64..5000))
        .prop_map(move |(s, e, x)| stay(stages[s], e, x));
    prop::collection::vec((prop::collection::vec(st, 0..10), prop::option::of("[a-c]")), 0..8).prop_map(|cs| {
        cs.into_iter()
            .enumerate()
            .map(|(i, (h, k))| card(&format!("c{i}"), k.as_deref(), h))
            .collect()
    })
}

proptest! {
    #[test]
    fn spec_106_any_input_gives_a_sane_report(cards in arb_cards()) {
        let r = compute_flow(&[work()], &cards, Window { since_ms: -2000 * S, until_ms: 2000 * S });
        let b = &r.boards[0];
        prop_assert!(b.phases.iter().all(|p| p.dwell_ms >= 0));
        prop_assert!(b.flow_time_p50_ms.is_none_or(|v| v >= 0));
        prop_assert!(b.flow_time_p85_ms >= b.flow_time_p50_ms);
        prop_assert!(b.efficiency.is_none_or(|e| (0.0..=1.0).contains(&e)));
        prop_assert_eq!(b.completed_by_kind.values().sum::<u32>(), b.completed);
        prop_assert!(b.phases.iter().map(|p| p.load).sum::<u32>() as usize <= cards.len());
    }

    #[test]
    fn spec_106_input_order_does_not_matter(cards in arb_cards()) {
        let w = Window { since_ms: -2000 * S, until_ms: 2000 * S };
        let mut other: Vec<Card> = cards.iter().rev().cloned().collect();
        for c in &mut other {
            c.history.reverse();
        }
        prop_assert_eq!(compute_flow(&[work()], &cards, w), compute_flow(&[work()], &other, w));
    }
}
```

- [ ] **Step 3: Run the tests and see them fail**

Run: `cargo test --manifest-path rust/scarlett-flow-rs/Cargo.toml --test spec_flow`
Expected: build error, unresolved imports from `scarlett_flow_rs`.

- [ ] **Step 4: Implement `flow.rs`** following the nine numbered rules, and re-export its items from `lib.rs`.

- [ ] **Step 5: Run the gate**

Run the three gate commands from Global Constraints (the first run creates `Cargo.lock`; after that use `--locked`).
Expected: 12 tests pass; Clippy and fmt are silent.

- [ ] **Step 6: Commit**

```bash
git add rust/scarlett-flow-rs
git commit -m "Add scarlett-flow-rs with the pure flow calculation"
```

---

### Task 2: The Postgres reader

**Files:**
- Create: `rust/scarlett-flow-rs/src/store.rs`, `rust/scarlett-flow-rs/tests/fixtures/schema.sql`
- Modify: `rust/scarlett-flow-rs/src/lib.rs`
- Test: `rust/scarlett-flow-rs/tests/spec_store.rs`

**Interfaces:**
- Consumes: `Board`, `Phase`, `PhaseKind`, `Card`, `Stay` from Task 1.
- Produces:
  - `#[derive(Debug, Clone, PartialEq)] pub struct Loaded { pub boards: Vec<Board>, pub cards: Vec<Card>, pub malformed: Vec<String> }`
  - `pub async fn connect(database_url: &str) -> Result<sqlx::PgPool, StoreError>` (5 second acquire timeout, at most 2 connections)
  - `pub async fn load(pool: &sqlx::PgPool, org_id: &str, project_id: &str) -> Result<Loaded, StoreError>`
  - `pub fn work_board() -> Board` (the seven Work phases in order: `intake` resting; `triage`, `planning`, `execute`, `pr-review` working; `done`, `canceled` terminal)
  - `#[derive(Debug, thiserror::Error)] pub enum StoreError { #[error("database unreachable at {target}")] Unavailable { target: String }, #[error("database query failed: {0}")] Query(String) }`

The two statements, exactly:

```sql
SELECT board_key, phase_key, kind FROM factory_board_phases
WHERE org_id = $1 AND factory_project_id = $2
ORDER BY board_key, "position"
```

```sql
SELECT b.id::text AS id, COALESCE(b.board, 'work') AS board, b.triage_type, b.stage_history
FROM factory_board_items b
WHERE b.org_id = $1 AND b.factory_project_id = $2
  AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id = b.id)
ORDER BY b.id
```

Rules:

- A phase row whose `kind` is not `resting`, `working` or `terminal` is skipped.
- If the project has no stored `work` board, `work_board()` is added to `boards`.
- `stage_history` must be a JSON array of objects with a string `stage`, an RFC 3339 string `enteredAt` and an optional RFC 3339 string `exitedAt` (the shape written by `rust/parity/factory-work-item-transition-store.rs`). Times become Unix milliseconds. Any other shape puts the card's id in `malformed` and leaves the card out of `cards`.
- `Unavailable.target` is `host:port/database`, built from `sqlx::postgres::PgConnectOptions` getters. `Query` carries the database's message only, never the connection URL.

- [ ] **Step 1: Write `tests/fixtures/schema.sql`**

Copy three `CREATE TABLE` statements, unchanged, and nothing else: `factory_board_item_tombstones` and `factory_board_items` from `rust/parity/factory-legacy-reroute-schema.sql`, and `factory_board_phases` from `rust/parity/whole-schema-boards.sql`.

- [ ] **Step 2: Write the failing tests in `tests/spec_store.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use scarlett_flow_rs::*;
use sqlx::PgPool;

async fn schema(pool: &PgPool) {
    sqlx::raw_sql(include_str!("fixtures/schema.sql")).execute(pool).await.unwrap();
}

async fn phase(pool: &PgPool, project: &str, board: &str, key: &str, position: i32, kind: &str) {
    sqlx::query(
        "INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, \"position\", name, kind) \
         VALUES (gen_random_uuid(), 'org', $1, $2, $3, $4, $3, $5)",
    )
    .bind(project).bind(board).bind(key).bind(position).bind(kind)
    .execute(pool).await.unwrap();
}

async fn item(pool: &PgPool, project: &str, board: Option<&str>, triage: Option<&str>, history: serde_json::Value) -> String {
    sqlx::query_scalar(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, triage_type, board, stages, \
         stage_history, sessions, created_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), 'org', $1, 'w', $2, $3, '[]', $4, '{}', 't', now(), now()) RETURNING id::text",
    )
    .bind(project).bind(triage).bind(board).bind(history)
    .fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_reads_boards_and_cards_for_one_project(pool: PgPool) {
    schema(&pool).await;
    phase(&pool, "p1", "work", "build", 1, "working").await;
    phase(&pool, "p1", "work", "queue", 0, "resting").await;
    phase(&pool, "p1", "work", "shipped", 2, "terminal").await;
    phase(&pool, "p1", "work", "odd", 3, "mystery").await;
    phase(&pool, "p2", "work", "elsewhere", 0, "resting").await;
    let id = item(&pool, "p1", None, Some("bug"), serde_json::json!([
        { "stage": "queue", "enteredAt": "2026-12-13T00:00:00.000Z", "by": "t", "exitedAt": "2026-12-13T00:01:00.500Z", "exitedBy": "t" },
        { "stage": "build", "enteredAt": "2026-12-13T00:01:00.500Z", "by": "t" }
    ])).await;
    item(&pool, "p2", None, None, serde_json::json!([])).await;

    let loaded = load(&pool, "org", "p1").await.unwrap();
    assert_eq!(loaded.boards.len(), 1);
    let keys: Vec<(&str, PhaseKind)> = loaded.boards[0].phases.iter().map(|p| (p.key.as_str(), p.kind)).collect();
    assert_eq!(keys, [("queue", PhaseKind::Resting), ("build", PhaseKind::Working), ("shipped", PhaseKind::Terminal)]);
    assert_eq!(loaded.cards, vec![Card {
        id,
        board: "work".to_owned(),
        kind: Some("bug".to_owned()),
        history: vec![
            Stay { stage: "queue".to_owned(), entered_ms: 1_797_120_000_000, exited_ms: Some(1_797_120_060_500) },
            Stay { stage: "build".to_owned(), entered_ms: 1_797_120_060_500, exited_ms: None },
        ],
    }]);
    assert!(loaded.malformed.is_empty());
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_skips_tombstones_and_lists_malformed_cards(pool: PgPool) {
    schema(&pool).await;
    let dead = item(&pool, "p1", None, None, serde_json::json!([])).await;
    sqlx::query("INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id) VALUES ($1::uuid, 'org', 'p1')")
        .bind(&dead).execute(&pool).await.unwrap();
    let bad_shape = item(&pool, "p1", None, None, serde_json::json!({ "stage": "intake" })).await;
    let bad_time = item(&pool, "p1", None, None, serde_json::json!([{ "stage": "intake", "enteredAt": "yesterday" }])).await;
    let good = item(&pool, "p1", Some("work"), None, serde_json::json!([])).await;

    let loaded = load(&pool, "org", "p1").await.unwrap();
    assert_eq!(loaded.cards.iter().map(|c| c.id.clone()).collect::<Vec<_>>(), vec![good]);
    let mut expected = vec![bad_shape, bad_time];
    expected.sort();
    let mut malformed = loaded.malformed.clone();
    malformed.sort();
    assert_eq!(malformed, expected);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_project_without_stored_phases_uses_the_work_board(pool: PgPool) {
    schema(&pool).await;
    let loaded = load(&pool, "org", "empty").await.unwrap();
    assert_eq!(loaded.boards, vec![work_board()]);
    assert_eq!(work_board().completed_phase(), Some("done"));
    assert_eq!(work_board().phases.len(), 7);
}

#[tokio::test]
async fn spec_108_unreachable_database_hides_the_password() {
    let err = connect("postgres://factory:sekrit@127.0.0.1:1/factory").await.unwrap_err();
    assert_eq!(err.to_string(), "database unreachable at 127.0.0.1:1/factory");
    assert!(!format!("{err:?}").contains("sekrit"));
}
```

The timestamp `2026-12-13T00:00:00Z` is `1_797_120_000_000` ms; if the assertion disagrees, recompute with `chrono` and report the corrected constant rather than changing the parsing.

- [ ] **Step 3: Run the tests and see them fail**

Run: `DATABASE_URL=postgres://factory:factory@localhost:5432/factory cargo test --manifest-path rust/scarlett-flow-rs/Cargo.toml --test spec_store -- --include-ignored`
Expected: build error, unresolved `load`, `connect`, `work_board`.

- [ ] **Step 4: Implement `store.rs`** to the Interfaces block and rules, using runtime `sqlx::query` (no `query!` macros).

- [ ] **Step 5: Run the gate, then the database tests**

Run the three gate commands, then the `--include-ignored` command from Global Constraints.
Expected: gate shows 13 passed and 3 ignored; with the database, 16 passed.

- [ ] **Step 6: Commit**

```bash
git add rust/scarlett-flow-rs
git commit -m "Read boards and stage history for the flow report"
```

---

### Task 3: The `scarlett-flow` command

**Files:**
- Create: `rust/scarlett-flow-rs/src/render.rs`
- Modify: `rust/scarlett-flow-rs/src/main.rs`, `rust/scarlett-flow-rs/src/lib.rs`
- Test: `rust/scarlett-flow-rs/tests/spec_cli.rs`

**Interfaces:**
- Consumes: `compute_flow`, `FlowReport`, `Window` (Task 1); `connect`, `load`, `Loaded`, `StoreError` (Task 2).
- Produces:
  - `pub fn render(report: &FlowReport, malformed: &[String], json: bool) -> String`
  - Command: `scarlett-flow report --org <id> --project <id> [--hours <n, default 24>] [--json] [--database-url <url>]`. `--database-url` falls back to the `DATABASE_URL` environment variable and is required.
  - Exit codes: 0 success; 2 usage error (clap's own); 3 `StoreError::Unavailable`; 1 anything else. Errors go to stderr as one line.

JSON output is `{"report": <FlowReport>, "malformed": [ids]}` from `serde_json::to_string_pretty`.

Text output, one block per board. Durations print as whole seconds below a minute (`45s`), then `Xm Ys`, then `Xh Ym`; a missing value prints `n/a`; efficiency is a whole percent followed by `(upper bound)`:

```
Flow report  2026-12-12T23:00:00Z .. 2026-12-13T00:33:20Z

board work
completed    1  (feature 1)
flow time    p50 30m 0s  p85 30m 0s
efficiency   83% (upper bound)
constraint   execute

phase       kind      load  dwell
intake      resting      1  39m 20s
triage      working      0  1m 0s
planning    working      0  4m 0s
execute     working      1  46m 30s
pr-review   working      0  6m 40s
done        terminal     0  0s
canceled    terminal     0  0s
```

Table columns: phase key left-aligned in 12 characters (or the longest key plus 2 when that is larger), kind left-aligned in 10, load right-aligned in 4, two spaces, dwell. The `completed` line lists kinds in alphabetical order inside the brackets and leaves the brackets out when nothing completed.

When `malformed` is not empty, a final line reads `malformed cards (N): id1, id2`. When `unknown_board_cards` is above 0, a line reads `cards on unknown boards: N`.

- [ ] **Step 1: Write the failing tests in `tests/spec_cli.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use assert_cmd::Command;
use scarlett_flow_rs::*;

const S: i64 = 1000;
const T0: i64 = 1_797_120_000_000;

fn bin() -> Command {
    let mut c = Command::cargo_bin("scarlett-flow").unwrap();
    c.env_remove("DATABASE_URL");
    c
}

fn stay(stage: &str, entered_s: i64, exited_s: Option<i64>) -> Stay {
    Stay { stage: stage.to_owned(), entered_ms: T0 + entered_s * S, exited_ms: exited_s.map(|s| T0 + s * S) }
}

fn fixed() -> FlowReport {
    let card = |id: &str, kind: Option<&str>, history| Card {
        id: id.to_owned(), board: "work".to_owned(), kind: kind.map(str::to_owned), history,
    };
    let cards = vec![
        card("a", Some("feature"), vec![
            stay("intake", 0, Some(100)), stay("triage", 100, Some(160)), stay("planning", 160, Some(400)),
            stay("execute", 400, Some(1000)), stay("intake", 1000, Some(1300)), stay("execute", 1300, Some(1500)),
            stay("pr-review", 1500, Some(1900)), stay("done", 1900, None),
        ]),
        card("b", None, vec![stay("intake", 50, None)]),
        card("c", Some("bug"), vec![stay("intake", 0, Some(10)), stay("execute", 10, None)]),
    ];
    compute_flow(&[work_board()], &cards, Window { since_ms: T0 - 3600 * S, until_ms: T0 + 2000 * S })
}

#[test]
fn spec_103_text_report_matches_the_layout() {
    let text = render(&fixed(), &[], false);
    for line in [
        "Flow report  2026-12-12T23:00:00Z .. 2026-12-13T00:33:20Z",
        "board work",
        "completed    1  (feature 1)",
        "flow time    p50 30m 0s  p85 30m 0s",
        "efficiency   83% (upper bound)",
        "constraint   execute",
        "intake      resting      1  39m 20s",
        "execute     working      1  46m 30s",
        "done        terminal     0  0s",
    ] {
        assert!(text.lines().any(|l| l.trim_end() == line), "missing line {line:?} in:\n{text}");
    }
    assert!(!text.contains("malformed"));
}

#[test]
fn spec_106_empty_report_prints_na_and_lists_malformed() {
    let t = T0;
    let empty = compute_flow(&[work_board()], &[], Window { since_ms: t, until_ms: t });
    let text = render(&empty, &["x1".to_owned(), "x2".to_owned()], false);
    assert!(text.contains("flow time    p50 n/a  p85 n/a"), "{text}");
    assert!(text.contains("efficiency   n/a") && text.contains("constraint   n/a"), "{text}");
    assert!(text.contains("malformed cards (2): x1, x2"), "{text}");
    let v: serde_json::Value = serde_json::from_str(&render(&empty, &["x1".to_owned()], true)).unwrap();
    assert_eq!(v["report"]["boards"][0]["completed"], 0);
    assert!(v["report"]["boards"][0]["efficiency"].is_null());
    assert_eq!(v["malformed"][0], "x1");
}

#[test]
fn spec_108_database_down_exits_3_without_the_password() {
    let out = bin()
        .args(["report", "--org", "o", "--project", "p", "--database-url", "postgres://factory:sekrit@127.0.0.1:1/factory"])
        .assert().code(3);
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(stderr.contains("database unreachable at 127.0.0.1:1/factory"), "{stderr}");
    assert!(!stderr.contains("sekrit"));
}

#[test]
fn spec_108_missing_arguments_are_usage_errors() {
    bin().args(["report", "--org", "o", "--project", "p"]).assert().code(2);
    bin().args(["report", "--database-url", "postgres://u@h/d"]).assert().code(2);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_108_report_end_to_end(pool: sqlx::PgPool) {
    sqlx::raw_sql(include_str!("fixtures/schema.sql")).execute(&pool).await.unwrap();
    let now = chrono::Utc::now();
    let at = |mins: i64| (now - chrono::Duration::minutes(mins)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    sqlx::query(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, triage_type, stages, stage_history, \
         sessions, created_by, created_at, updated_at) VALUES (gen_random_uuid(), 'org', 'p1', 'w', 'feature', '[]', $1, '{}', 't', now(), now())",
    )
    .bind(serde_json::json!([
        { "stage": "intake", "enteredAt": at(30), "exitedAt": at(20) },
        { "stage": "execute", "enteredAt": at(20), "exitedAt": at(5) },
        { "stage": "done", "enteredAt": at(5) }
    ]))
    .execute(&pool).await.unwrap();
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(pool.connect_options().get_database().unwrap());
    let out = tokio::task::spawn_blocking(move || {
        bin().args(["report", "--org", "org", "--project", "p1", "--hours", "1", "--json", "--database-url", url.as_str()]).assert().success()
    }).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let board = &v["report"]["boards"][0];
    assert_eq!(board["completed"], 1);
    assert_eq!(board["completed_by_kind"]["feature"], 1);
    assert_eq!(board["flow_time_p50_ms"], 900_000);
    assert_eq!(board["constraint"], "execute");
}
```

- [ ] **Step 2: Run the tests and see them fail**

Run: `cargo test --manifest-path rust/scarlett-flow-rs/Cargo.toml --test spec_cli`
Expected: build error, unresolved `render`.

- [ ] **Step 3: Implement `render.rs` and `main.rs`.**

`main.rs` holds the clap structs and a `#[tokio::main]` entry that returns `std::process::ExitCode`. The window is `now - hours` to `now`. Timestamps in the header are RFC 3339 in UTC with whole seconds.

- [ ] **Step 4: Run the gate, then the database tests**

Run the three gate commands, then the `--include-ignored` command.
Expected: gate shows 17 passed and 4 ignored; with the database, 21 passed.

- [ ] **Step 5: Try it against the container's database**

Run: `cargo run --locked --manifest-path rust/scarlett-flow-rs/Cargo.toml -- report --org org --project none --database-url postgres://factory:factory@localhost:5432/factory`
Expected: exit code 1 and a one-line `database query failed: …` message naming the missing table (this container's database has no Factory schema). That proves the error path on a real connection; the end-to-end test covers the success path.

- [ ] **Step 6: Commit**

```bash
git add rust/scarlett-flow-rs
git commit -m "Add the scarlett-flow report command"
```

---

## Amendments after the final review (2026-12-13)

The whole-crate review found that three of the plan's own rules gave misleading numbers. These amendments replace the rules they name. Where an amendment and an earlier section disagree, the amendment wins. The work is one fix task on top of commit `3f38ca7a`.

Why: a card in this Factory can sit in several stages at once (its `stages` column is an array, and several writers stamp every starting stage with one timestamp). Every writer sets `exitedAt` when a stage is left. The backlog phase (`intake`) holds every card that has not started, so total dwell always points at it.

### A. Calculation (`src/flow.rs`, `tests/spec_flow.rs`)

**A1. Rule 3 is replaced.** Drop stays whose `stage` is not a phase of the board and stays with `entered_ms > until_ms`. Sort the rest by `(entered_ms, exited_ms.is_none(), exited_ms, stage)`, so at one timestamp closed stays come before open ones. A stay with an `exited_ms` ends there. A stay without one ends at the smallest `entered_ms` among the card's kept stays that is strictly greater than its own, or at `until_ms` when there is none. An end earlier than the start is moved to the start.

**A2. Rule 8 is replaced.** A card counts toward the `load` of a resting or working phase when it has at least one stay in that phase with no `exited_ms` whose end under A1 is `until_ms`. A card counts once per phase and may count in more than one phase. `load` of a terminal phase is 0.

**A3. Rule 9 is replaced, and `PhaseFlow` gains `pub flow_dwell_ms: i64`** (declared after `dwell_ms`). A card's flow start is the `entered_ms` of its first stay in a working phase, whether or not the card completed. `flow_dwell_ms` of a resting or working phase is the sum, over the board's cards that have a flow start, of every stay in it clipped to `max(since_ms, flow_start)..until_ms`. It is 0 for terminal phases. `constraint` is the resting or working phase with the largest `flow_dwell_ms`; on a tie, the earlier phase in board order; `None` when all are 0. `dwell_ms` (rule 7) is unchanged.

**A4. `BoardFlow` gains `pub flow_time_count: u32`** (declared after `flow_time_p85_ms`): the number of cards in the flow-time sample of rule 5.

**A5. `FlowReport` gains `pub unknown_phase_stays: u32`** (declared after `unknown_board_cards`): the number of stays, on cards whose board is known, whose `stage` is not a phase of that board.

Test changes in `tests/spec_flow.rs`:

- In `spec_106_any_input_gives_a_sane_report`, replace the last `prop_assert!` (the load sum) with `prop_assert!(b.phases.iter().all(|p| p.load as usize <= cards.len()));` and add `prop_assert!(b.phases.iter().all(|p| p.flow_dwell_ms >= 0 && p.flow_dwell_ms <= p.dwell_ms));`.
- In `spec_103_dwell_per_phase_and_the_constraint`, add: `assert_eq!(phase(b, "intake").flow_dwell_ms, 300 * S);`, `assert_eq!(phase(b, "execute").flow_dwell_ms, 2790 * S);`, `assert_eq!(phase(b, "triage").flow_dwell_ms, 60 * S);`.
- In `spec_102_flow_time_starts_at_the_first_working_phase`, add `assert_eq!(b.flow_time_count, 1);`.
- Add these tests:

```rust
#[test]
fn spec_103_backlog_is_not_the_constraint() {
    let mut cards: Vec<Card> = (0..5)
        .map(|i| card(&format!("p{i}"), None, vec![stay("intake", 0, None)]))
        .collect();
    cards.push(card("w", None, vec![stay("execute", 0, None)]));
    let b = &compute_flow(&[work()], &cards, Window { since_ms: 0, until_ms: 1000 * S }).boards[0];
    assert_eq!((phase(b, "intake").dwell_ms, phase(b, "intake").flow_dwell_ms), (5000 * S, 0));
    assert_eq!((phase(b, "execute").dwell_ms, phase(b, "execute").flow_dwell_ms), (1000 * S, 1000 * S));
    assert_eq!(b.constraint.as_deref(), Some("execute"));
}

#[test]
fn spec_104_load_needs_an_open_stay() {
    let cards = vec![
        card("left", None, vec![stay("execute", 0, Some(100))]),
        card("both", None, vec![stay("intake", 0, None), stay("execute", 0, None)]),
    ];
    let b = &compute_flow(&[work()], &cards, win()).boards[0];
    assert_eq!((phase(b, "intake").load, phase(b, "execute").load), (1, 1));
    assert_eq!(phase(b, "intake").dwell_ms, 2000 * S);
    assert_eq!(phase(b, "execute").dwell_ms, 2100 * S);
}

#[test]
fn spec_106_same_instant_stays_keep_their_time() {
    let cards = vec![card("a", None, vec![
        stay("triage", 0, Some(100)),
        stay("planning", 100, Some(100)),
        stay("execute", 100, None),
    ])];
    let b = &compute_flow(&[work()], &cards, win()).boards[0];
    assert_eq!(phase(b, "triage").dwell_ms, 100 * S);
    assert_eq!(phase(b, "planning").dwell_ms, 0);
    assert_eq!(phase(b, "execute").dwell_ms, 1900 * S);
    assert_eq!((phase(b, "planning").load, phase(b, "execute").load), (0, 1));
    assert_eq!(b.constraint.as_deref(), Some("execute"));
}

#[test]
fn spec_106_sample_size_and_unknown_stays_are_reported() {
    let cards = vec![
        card("x", None, vec![stay("execute", 0, Some(10)), stay("done", 10, None)]),
        card("y", None, vec![stay("intake", 0, Some(10)), stay("done", 10, None), stay("review", 5, Some(6))]),
    ];
    let r = compute_flow(&[work()], &cards, win());
    assert_eq!((r.boards[0].completed, r.boards[0].flow_time_count), (2, 1));
    assert_eq!(r.unknown_phase_stays, 1);
}
```

Expected count for `spec_flow`: 16 tests.

### B. Reader (`src/store.rs`, `tests/spec_store.rs`)

**B1. `StoreError` gains a third variant:** `#[error("database url is not valid; percent-encode special characters in the password")] InvalidUrl`. `connect` returns it, before any network use, when the URL does not parse, or when an `@` appears after the URL's authority part, that is, after the first `/`, `?` or `#` that follows `://`. (The first version of this rule compared the text after the last `@` with the parsed host; it let a URL through when the user name equalled the host name, so it was replaced after the re-review.) (An unencoded `/`, `?` or `#` in a password makes the parser take the user name as the host and part of the password as the port or database name.) `Unavailable` is now only for a parsed URL whose server cannot be reached.

**B2. The connection is read-only by setting:** `connect` adds the server option `default_transaction_read_only=on` through `PgConnectOptions::options`.

Add these tests to `tests/spec_store.rs`:

```rust
#[tokio::test]
async fn spec_108_ambiguous_or_broken_urls_are_rejected_without_echo() {
    for url in [
        "postgres://factory:/sekrit@localhost:5432/factory",
        "postgres://factory:12/sekrit@localhost:5432/factory",
        "postgres://factory:12?sekrit@localhost/factory",
        "not a url sekrit",
    ] {
        let err = connect(url).await.unwrap_err();
        assert!(matches!(err, StoreError::InvalidUrl), "{url}");
        assert!(!err.to_string().contains("sekrit") && !format!("{err:?}").contains("sekrit"));
    }
}

#[tokio::test]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_connections_are_read_only() {
    let pool = connect(&std::env::var("DATABASE_URL").unwrap()).await.unwrap();
    let mode: String = sqlx::query_scalar("SHOW default_transaction_read_only").fetch_one(&pool).await.unwrap();
    assert_eq!(mode, "on");
}
```

### C. Command and output (`src/render.rs`, `src/main.rs`, `tests/spec_cli.rs`)

**C1.** `StoreError::InvalidUrl` exits with code 2.

**C2.** Output is written with `writeln!` to a locked stdout and a write error is ignored, so a closed pipe does not panic.

**C3. Text layout changes:**

- The flow time line ends with the sample size: `flow time    p50 30m 0s  p85 30m 0s  (n=1)`; with no sample, `flow time    p50 n/a  p85 n/a  (n=0)`.
- The constraint line says what it measures: `constraint   execute (most time in flow)`; with none, `constraint   n/a`.
- The table gains a column. Header: `phase       kind      load  dwell       in flow`. In each row the dwell is left-aligned in 10 characters, then two spaces, then `flow_dwell_ms` as a duration. `dwell` is all card time in the phase inside the window; `in flow` counts only time after each card first started work.
- After the `cards on unknown boards` line, when `unknown_phase_stays` is above 0: `stays in unknown phases: N`.

Test changes in `tests/spec_cli.rs`:

- In `spec_103_text_report_matches_the_layout`, the expected lines become:

```rust
        "Flow report  2026-12-12T23:00:00Z .. 2026-12-13T00:33:20Z",
        "board work",
        "completed    1  (feature 1)",
        "flow time    p50 30m 0s  p85 30m 0s  (n=1)",
        "efficiency   83% (upper bound)",
        "constraint   execute (most time in flow)",
        "phase       kind      load  dwell       in flow",
        "intake      resting      1  39m 20s     5m 0s",
        "execute     working      1  46m 30s     46m 30s",
        "done        terminal     0  0s          0s",
```

- In `spec_106_empty_report_prints_na_and_lists_malformed`, the flow time assertion becomes `text.contains("flow time    p50 n/a  p85 n/a  (n=0)")`.
- Add these tests:

```rust
#[test]
fn spec_103_long_stays_print_hours_and_unknown_stays_are_listed() {
    let cards = vec![Card {
        id: "a".to_owned(),
        board: "work".to_owned(),
        kind: None,
        history: vec![stay("execute", 0, None), stay("review", 0, None)],
    }];
    let report = compute_flow(&[work_board()], &cards, Window { since_ms: T0, until_ms: T0 + 11_100 * S });
    let text = render(&report, &[], false);
    assert!(text.lines().any(|l| l.trim_end() == "execute     working      1  3h 5m       3h 5m"), "{text}");
    assert!(text.contains("stays in unknown phases: 1"), "{text}");
}

#[test]
fn spec_108_ambiguous_url_exits_2_without_the_password() {
    let out = bin()
        .args(["report", "--org", "o", "--project", "p", "--database-url", "postgres://factory:/sekrit@localhost:5432/factory"])
        .assert().code(2);
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(stderr.contains("database url is not valid"), "{stderr}");
    assert!(!stderr.contains("sekrit"));
}
```

Totals as built: the gate shows 25 passed and 5 ignored; with the database, 30 passed (the fix added one test for host case and IPv6 brackets).

### D. Left as they are, on purpose

- A card completed, reopened and completed again counts once, at its first completion (SPEC-101).
- Closed stays that overlap in time each count toward dwell; efficiency stays clamped to 1.
- A card with no `board` value is read as board `work`.
- `render` keeps its signature; JSON serialisation of these types cannot fail.

