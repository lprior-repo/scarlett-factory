# Scarlett Rust Foundation Implementation Plan

> **Superseded on 2026-12-13.** This plan assumed no Rust code existed. `main` already holds a Rust port under `rust/`, so only Task 1 was built (now `rust/outcome/types`). Tasks 2 to 6 will not be built. The live plan is `2026-12-13-scarlett-outcome-01-flow-report.md`; the roadmap is `2026-12-13-scarlett-rust-00-roadmap.md`.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Rust workspace that validates Scarlett's two config files, records every station event in an append-only Postgres log, and prints the flow report from that log.

**Architecture:** Four crates. `scarlett-types` holds the shared vocabulary (ids, stations, event kinds, failure classes). `scarlett-config` turns `factory.yaml` and `goals.yaml` into validated structs. `scarlett-log` owns the Postgres schema, the append function and a pure flow calculation. `scarlett-cli` is a thin `scarlett` binary over the other three. The first three live under `scarlett-core/` because they become the protected core in design Phase 2.

**Tech Stack:** Rust 1.97, edition 2024. serde, serde-saphyr, garde, schemars, strum, bon, thiserror, miette, sqlx (Postgres), jiff, jiff-sqlx, tokio, clap. Tests: cargo-nextest, proptest, insta, assert_cmd.

**Spec:** `docs/superpowers/specs/2026-12-13-scarlett-factory-design.md` (Sections 16, 17, 18, 19, 20 and Phase 1 of Section 22). Live copy: https://claude.ai/artifact/SLcePhKxSKSNinaK5V4NEN. Roadmap and library map: `docs/superpowers/plans/2026-12-13-scarlett-rust-00-roadmap.md`.

## Global Constraints

- Rust only. No TypeScript, JavaScript or shell script is added. The existing TypeScript is not touched by this plan (Plan 7 deletes it).
- Scarlett never runs a shell and no crate in this plan starts any program. `std::process::Command::new` is a denied Clippy method.
- YAML is parsed with `serde-saphyr` only. `serde_yaml` and `serde_yml` are banned in `deny.toml`.
- Every crate version is pinned once, in `[workspace.dependencies]`.
- No `unsafe`. No `unwrap`, `expect`, `panic!` or slice indexing outside tests.
- SQL uses runtime `sqlx::query` and `sqlx::query_as`, not the `query!` macros, so the workspace builds without a database.
- Every behaviour below has a clause id `SPEC-NNN`. Every test that proves a clause is named `spec_NNN_<what_it_proves>` (Section 17).
- All tables live in the Postgres schema `scarlett`, so they cannot collide with the Mastra tables in the same database.
- Wire codes are copied from the spec and must not change:
  - Stations, in pipeline order: `plan`, `contract`, `implement`, `gate`, `review`, `merge`, `outcome`
  - Event kinds: `enter`, `start`, `wait`, `done`, `fail`, `escalate`, `cancel`
  - Flow items: `feature`, `defect`, `risk`, `debt`, `improvement`
  - Plan types: `planned`, `unplanned`, `canceled`, `aged`
  - Tiers, cheapest first: `cheap`, `mid`, `smart`
  - Domains: `incubation`, `transformation`, `core`, `platform`
  - Failure classes: `contract_ambiguous`, `contract_wrong`, `model_capability`, `missing_context`, `flaky_test`, `env_failure`, `merge_conflict`, `wrong_route`, `review_disagreement`, `hypothesis_refuted`
  - Evidence levels, weakest first: `tested`, `property_tested`, `fuzzed`, `model_checked`, `proven`
- Database tests need a Postgres 16 or newer at `DATABASE_URL`. On Lewis's machine: `docker compose up -d --wait`, then `export DATABASE_URL=postgres://factory:factory@localhost:54330/factory`.
- Commit after each task on the current branch. Do not push unless Lewis asks.

## Spec Clauses

| Id | Clause |
|---|---|
| SPEC-001 | A bead id is 1 to 64 characters from `a-z`, `0-9` and `-`, and does not start or end with `-`. |
| SPEC-002 | Every code enum serializes to exactly the wire codes above and parses back to the same variant. |
| SPEC-003 | A `fail` event always carries a failure class. No other kind can carry one. Enforced by the Rust type and by a database check. |
| SPEC-004 | Config files are parsed strictly: an unknown field, a duplicate key or a missing field is an error that names the line. |
| SPEC-005 | `factory.yaml` obeys the factory rules (Task 2). |
| SPEC-006 | `goals.yaml` obeys the goals rules (Task 3). |
| SPEC-007 | A key-result check is a program name and an argument list. The program is a bare name on the allow-list. A shell can never be on the allow-list. |
| SPEC-008 | The event table is append-only: `UPDATE`, `DELETE` and `TRUNCATE` fail. |
| SPEC-009 | Appending the same event twice stores it once. The key is `bead:station:kind:attempt`. |
| SPEC-010 | The flow report follows the metric definitions in Section 20 (Task 5). |
| SPEC-011 | The flow calculation is total: any event list gives finite, non-negative numbers, and never `NaN`. |
| SPEC-012 | The CLI exits 0 on success, 2 on invalid config or usage, 3 when the database is unreachable, and never prints a password. |

## Review Focus

1. **Duplicate key in a YAML file** (a second `merge:` further down). Expected: rejected with the line number, never "last one wins". Test in Task 2.
2. **Events out of order or with skewed clocks** (a `done` stamped before its `start`). Expected: zero-length interval, never a negative duration. Test in Task 5.
3. **A bead that started and never finished** (worker crashed). Expected: its open interval is closed at the report's end time, and a bead that has waited for days still shows in load and wait even with no event in the window. Tests in Task 4 and Task 5.
4. **Database down or wrong password.** Expected: one line naming host, port and database, exit code 3, password not shown. Tests in Task 4 and Task 6.
5. **Empty window** (fresh install, nothing merged). Expected: zeros and `n/a`, valid JSON, no `NaN`, no division by zero. Tests in Task 5 and Task 6.

## File Structure

```
Cargo.toml                         workspace, pinned dependencies, lints
rust-toolchain.toml                1.97.0 with clippy and rustfmt
clippy.toml                        test allowances, disallowed Command::new
deny.toml                          banned crates
.config/nextest.toml               `spec` profile
examples/factory.yaml              valid sample (also a test fixture)
examples/goals.yaml                valid sample (also a test fixture)
scarlett-core/types/               crate scarlett-types
  src/lib.rs  id.rs  codes.rs  event.rs  bead.rs
  tests/spec_types.rs
scarlett-core/config/              crate scarlett-config
  src/lib.rs  error.rs  factory.rs  goals.rs
  tests/spec_factory.rs  tests/spec_goals.rs
scarlett-core/log/                 crate scarlett-log
  migrations/0001_event_log.sql
  src/lib.rs  error.rs  store.rs  flow.rs
  tests/spec_store.rs  tests/spec_flow.rs
scarlett/cli/                      crate scarlett-cli, binary `scarlett`
  src/main.rs  lib.rs  render.rs
  tests/spec_cli.rs
```

Integration test files start with `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]`.

---

### Task 1: Workspace, guard rails and `scarlett-types`

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml`, `clippy.toml`, `deny.toml`, `.config/nextest.toml`
- Modify: `.gitignore` (add the line `target/`)
- Create: `scarlett-core/types/Cargo.toml`, `scarlett-core/types/src/{lib,id,codes,event,bead}.rs`
- Test: `scarlett-core/types/tests/spec_types.rs`

**Interfaces:**
- Consumes: nothing.
- Produces (all re-exported from `scarlett_types`):
  - `pub fn check_id(s: &str) -> Result<(), IdError>`
  - `pub struct BeadId` with `parse(&str) -> Result<BeadId, IdError>`, `as_str(&self) -> &str`; implements `Display`, `FromStr`, `Ord`, `Hash`, `Clone`, serde as a plain string (deserialize validates)
  - `pub enum IdError { Empty, TooLong { len: usize }, BadChar { ch: char, at: usize }, EdgeHyphen }`
  - Code enums `Station`, `FlowItem`, `PlanType`, `Tier`, `Domain`, `FailureClass`, `EvidenceLevel`, `Direction { Up, Down }`; each `Copy + Ord + Hash`, serde and strum in `snake_case`, with `strum::VariantArray`, `Display`, `EnumString`, `IntoStaticStr`, and `schemars::JsonSchema`. Variants are declared in the order given in Global Constraints.
  - `impl Station { pub fn is_machine(self) -> bool }` (true for `Gate`, `Merge`, `Outcome`)
  - `pub enum EventKind { Enter, Start, Wait, Done, Fail { cause: FailureClass }, Escalate, Cancel }` with `code(&self) -> &'static str`, `cause(&self) -> Option<FailureClass>`, `from_parts(kind: &str, cause: Option<&str>) -> Result<EventKind, CodeError>`
  - `pub enum CodeError { UnknownKind(String), UnknownCause(String), FailWithoutCause, CauseWithoutFail { kind: String } }`
  - `pub struct Cost { pub gpu_s: f32, pub tokens: i32, pub usd: f32 }` (`Default`)
  - `pub struct NewEvent { pub bead_id: BeadId, pub at: jiff::Timestamp, pub station: Station, pub kind: EventKind, pub attempt: u32, pub tier: Option<Tier>, pub lane: Option<String>, pub model: Option<String>, pub evidence: Option<EvidenceLevel>, pub near_miss: bool, pub cost: Cost, pub detail: serde_json::Value }` deriving `bon::Builder` (`attempt` defaults to 1, `near_miss` to false, `cost` to default, `detail` to `Value::Null`), with `pub fn idem_key(&self) -> String`
  - `pub struct Event { pub id: i64, pub body: NewEvent }`
  - `pub struct NewBead { pub id: BeadId, pub product: String, pub objective_id: Option<String>, pub kr_id: Option<String>, pub hypothesis: String, pub flow_item: FlowItem, pub plan_type: PlanType, pub domain: Domain, pub difficulty: Option<String>, pub start_tier: Tier, pub parent_bead: Option<BeadId>, pub variant_group: Option<String>, pub contract_version: i32, pub created_at: jiff::Timestamp }` deriving `bon::Builder`
  - `JsonSchema` is derived on the code enums only (schemars has no jiff 1.x support).
  - Derives the tests rely on: `IdError` and `CodeError` are `Debug + Clone + PartialEq + Eq`; `EventKind` is `Debug + Clone + Copy + PartialEq + Eq`; `Cost`, `NewEvent`, `Event` and `NewBead` are `Debug + Clone + PartialEq`.
  - `attempt` is the number of the try at that station, starting at 1. Each new `start` at a station is a new attempt, so one attempt has at most one event of each kind.

- [ ] **Step 1: Write the workspace files**

`Cargo.toml`:

```toml
[workspace]
resolver = "3"
members = ["scarlett-core/types", "scarlett-core/config", "scarlett-core/log", "scarlett/cli"]

[workspace.package]
edition = "2024"
rust-version = "1.94"
publish = false

[workspace.dependencies]
scarlett-types = { path = "scarlett-core/types" }
scarlett-config = { path = "scarlett-core/config" }
scarlett-log = { path = "scarlett-core/log" }
serde = { version = "1.0.230", features = ["derive"] }
serde_json = "1.0.157"
serde-saphyr = { version = "3.0.0", features = ["garde", "miette"] }
garde = { version = "0.23.0", features = ["derive", "url"] }
schemars = "1.2.3"
strum = { version = "0.28.0", features = ["derive"] }
bon = "3.10.3"
thiserror = "2.0.21"
miette = { version = "7.6.0", features = ["fancy"] }
jiff = { version = "1.1.1", features = ["serde"] }
jiff-sqlx = { version = "1.0.0", features = ["postgres"] }
sqlx = { version = "0.9.1", default-features = false, features = ["runtime-tokio", "tls-rustls", "postgres", "migrate", "macros", "json"] }
tokio = { version = "1.54.2", features = ["macros", "rt-multi-thread"] }
clap = { version = "4.6.10", features = ["derive", "env"] }
proptest = "1.12.0"
insta = { version = "1.49.0", features = ["json"] }
assert_cmd = "2.2.2"
tempfile = "3"
url = "2"

[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
indexing_slicing = "deny"
disallowed_methods = "deny"
```

`rust-toolchain.toml`:

```toml
[toolchain]
channel = "1.97.0"
components = ["clippy", "rustfmt"]
```

`clippy.toml`:

```toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-panic-in-tests = true
allow-indexing-slicing-in-tests = true
disallowed-methods = [
  { path = "std::process::Command::new", reason = "Scarlett never runs a shell; programs start only in scarlett-sandbox (Plan 2)" },
]
```

`deny.toml`:

```toml
[bans]
multiple-versions = "allow"
deny = [
  { crate = "serde_yaml", reason = "archived; use serde-saphyr" },
  { crate = "serde_yml", reason = "deprecated; use serde-saphyr" },
  { crate = "xshell", reason = "Scarlett never runs a shell" },
  { crate = "duct", reason = "Scarlett never runs a shell" },
  { crate = "cmd_lib", reason = "Scarlett never runs a shell" },
  { crate = "subprocess", reason = "programs start only in scarlett-sandbox" },
]
```

`.config/nextest.toml`:

```toml
[profile.default]
fail-fast = false

[profile.spec]
default-filter = 'test(/spec_\d{3}_/)'
```

Each crate's `Cargo.toml` uses `edition.workspace = true`, `rust-version.workspace = true`, `publish.workspace = true`, `[lints] workspace = true`, and `dep.workspace = true` for every dependency.

- [ ] **Step 2: Install the two developer tools**

Run: `cargo install --locked cargo-nextest@0.9.152 cargo-deny@0.22.3`
Expected: both report `Installed package`.

- [ ] **Step 3: Write the failing tests in `scarlett-core/types/tests/spec_types.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use proptest::prelude::*;
use scarlett_types::*;
use strum::VariantArray;

fn codes<T: VariantArray + ToString>() -> Vec<String> {
    T::VARIANTS.iter().map(ToString::to_string).collect()
}

#[test]
fn spec_001_bead_id_accepts_valid() {
    for ok in ["a", "vb-112", "ex-o1-kr1", &"a".repeat(64)] {
        assert_eq!(BeadId::parse(ok).unwrap().as_str(), ok);
    }
}

#[test]
fn spec_001_bead_id_rejects_invalid() {
    assert_eq!(BeadId::parse(""), Err(IdError::Empty));
    assert_eq!(BeadId::parse(&"a".repeat(65)), Err(IdError::TooLong { len: 65 }));
    assert_eq!(BeadId::parse("Vb-1"), Err(IdError::BadChar { ch: 'V', at: 0 }));
    assert_eq!(BeadId::parse("vb_1"), Err(IdError::BadChar { ch: '_', at: 2 }));
    assert_eq!(BeadId::parse("vb 1"), Err(IdError::BadChar { ch: ' ', at: 2 }));
    assert_eq!(BeadId::parse("-vb"), Err(IdError::EdgeHyphen));
    assert_eq!(BeadId::parse("vb-"), Err(IdError::EdgeHyphen));
}

#[test]
fn spec_001_bead_id_deserialize_validates() {
    assert!(serde_json::from_str::<BeadId>("\"vb-112\"").is_ok());
    assert!(serde_json::from_str::<BeadId>("\"VB 112\"").is_err());
}

proptest! {
    #[test]
    fn spec_001_valid_ids_round_trip(s in "[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?") {
        let id = BeadId::parse(&s).unwrap();
        let json = serde_json::to_string(&id).unwrap();
        prop_assert_eq!(serde_json::from_str::<BeadId>(&json).unwrap(), id);
    }

    #[test]
    fn spec_001_parse_never_panics(s in ".*") {
        let _ = BeadId::parse(&s);
    }
}

#[test]
fn spec_002_wire_codes_match_design() {
    assert_eq!(codes::<Station>(), ["plan", "contract", "implement", "gate", "review", "merge", "outcome"]);
    assert_eq!(codes::<FlowItem>(), ["feature", "defect", "risk", "debt", "improvement"]);
    assert_eq!(codes::<PlanType>(), ["planned", "unplanned", "canceled", "aged"]);
    assert_eq!(codes::<Tier>(), ["cheap", "mid", "smart"]);
    assert_eq!(codes::<Domain>(), ["incubation", "transformation", "core", "platform"]);
    assert_eq!(codes::<FailureClass>(), [
        "contract_ambiguous", "contract_wrong", "model_capability", "missing_context", "flaky_test",
        "env_failure", "merge_conflict", "wrong_route", "review_disagreement", "hypothesis_refuted",
    ]);
    assert_eq!(codes::<EvidenceLevel>(), ["tested", "property_tested", "fuzzed", "model_checked", "proven"]);
    assert_eq!(codes::<Direction>(), ["up", "down"]);
}

#[test]
fn spec_002_serde_and_strum_agree() {
    for s in Station::VARIANTS {
        assert_eq!(serde_json::to_string(s).unwrap(), format!("\"{s}\""));
        assert_eq!(s.to_string().parse::<Station>().unwrap(), *s);
    }
    for f in FailureClass::VARIANTS {
        assert_eq!(serde_json::to_string(f).unwrap(), format!("\"{f}\""));
        assert_eq!(f.to_string().parse::<FailureClass>().unwrap(), *f);
    }
    assert!(EvidenceLevel::Tested < EvidenceLevel::Proven);
    assert!(Tier::Cheap < Tier::Smart);
    assert!(Station::Gate.is_machine() && Station::Merge.is_machine() && Station::Outcome.is_machine());
    assert!(!Station::Review.is_machine());
}

#[test]
fn spec_003_fail_needs_a_cause_and_only_fail_has_one() {
    assert_eq!(
        EventKind::from_parts("fail", Some("flaky_test")),
        Ok(EventKind::Fail { cause: FailureClass::FlakyTest })
    );
    assert_eq!(EventKind::from_parts("fail", None), Err(CodeError::FailWithoutCause));
    assert_eq!(
        EventKind::from_parts("done", Some("flaky_test")),
        Err(CodeError::CauseWithoutFail { kind: "done".into() })
    );
    assert_eq!(EventKind::from_parts("nope", None), Err(CodeError::UnknownKind("nope".into())));
    assert_eq!(EventKind::from_parts("fail", Some("nope")), Err(CodeError::UnknownCause("nope".into())));
    let k = EventKind::Fail { cause: FailureClass::EnvFailure };
    assert_eq!((k.code(), k.cause()), ("fail", Some(FailureClass::EnvFailure)));
    assert_eq!((EventKind::Done.code(), EventKind::Done.cause()), ("done", None));
}

#[test]
fn spec_009_idem_key_is_bead_station_kind_attempt() {
    let ev = NewEvent::builder()
        .bead_id(BeadId::parse("vb-112").unwrap())
        .at("2026-12-13T00:00:00Z".parse().unwrap())
        .station(Station::Implement)
        .kind(EventKind::Fail { cause: FailureClass::FlakyTest })
        .attempt(2)
        .build();
    assert_eq!(ev.idem_key(), "vb-112:implement:fail:2");
}
```

- [ ] **Step 4: Run the tests and see them fail**

Run: `cargo nextest run -p scarlett-types`
Expected: build error, `unresolved import scarlett_types::...`.

- [ ] **Step 5: Implement `scarlett-types`** to the Interfaces block above.

`check_id` is the single place the id rule lives; `BeadId::parse` calls it. Check order: empty, length, edge hyphen, then first bad character. `BeadId` uses `#[serde(try_from = "String", into = "String")]`. The enum string forms come from derives only; there is no hand-written `match` from name to variant.

- [ ] **Step 6: Run the tests and the guard rails**

Run: `cargo nextest run -p scarlett-types && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check && cargo deny check bans`
Expected: all tests pass; Clippy and fmt are silent; cargo-deny prints `bans ok`.

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml Cargo.lock rust-toolchain.toml clippy.toml deny.toml .config .gitignore scarlett-core/types
git commit -m "Add Rust workspace, guard rails and scarlett-types"
```

---

### Task 2: `scarlett-config`, the `factory.yaml` file

**Files:**
- Create: `scarlett-core/config/Cargo.toml`, `scarlett-core/config/src/{lib,error,factory}.rs`, `examples/factory.yaml`
- Test: `scarlett-core/config/tests/spec_factory.rs`

**Interfaces:**
- Consumes: `Tier`, `Station` from Task 1.
- Produces:
  - `pub fn parse_factory(src: &str, file: &str) -> Result<FactoryConfig, ConfigError>`
  - `pub fn load_factory(path: &std::path::Path) -> Result<FactoryConfig, ConfigError>`
  - `pub struct FactoryConfig { pub version: u32, pub tiers: Tiers, pub stations: Stations, pub escalation: Escalation, pub bead: BeadLimits, pub routing: Routing, pub checks: Checks }`
  - `pub struct Tiers { pub cheap: TierConfig, pub mid: TierConfig, pub smart: TierConfig }`; `pub struct TierConfig { pub model: String, pub endpoint: String }`
  - `pub struct Stations { pub plan, pub contract, pub implement, pub gate, pub review, pub merge, pub outcome: StationConfig }` with `pub fn get(&self, s: Station) -> &StationConfig`
  - `pub struct StationConfig { pub tier: Option<Tier>, pub limit: u32, pub enabled: bool /* default true */, pub reason: Option<String>, pub metric: Option<String> }`
  - `pub struct Escalation { pub cheap_tries: u32 }`, `pub struct BeadLimits { pub max_changed_lines: u32 }`, `pub struct Routing { pub exploring_share: f64 }`, `pub struct Checks { pub allowed_programs: Vec<String> }`
  - `pub const SHELLS: &[&str] = &["sh", "bash", "zsh", "fish", "dash", "ksh", "csh", "tcsh", "nu", "cmd", "cmd.exe", "powershell", "pwsh", "env", "xargs", "sudo", "busybox"];`
  - `pub enum ConfigError { Io { path: PathBuf, source: std::io::Error }, Yaml { file: String, src: String, source: serde_saphyr::Error }, Rule { file: String, rule: Rule, message: String } }` with `pub fn report(&self) -> miette::Report`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Rule { MergeLimit, MachineStationTier, MachineStationDisabled, ModelStationNeedsTier, ScaffoldingUnjustified, ProgramNotBare, ShellInAllowList, DuplicateId, DirectionMismatch, BudgetShareSum, ProgramNotAllowed }` (the last four are used in Task 3)
  - Every config struct derives `Deserialize, Serialize, JsonSchema, garde::Validate, Debug, Clone` with `#[serde(deny_unknown_fields)]`.

Rules. Single-field rules are garde attributes, so the library reports them with the line (`ConfigError::Yaml`). Cross-field rules are checked after parsing (`ConfigError::Rule`).

| Rule | Where |
|---|---|
| `version` is 1 | garde `range(min = 1, max = 1)` |
| `model` not empty; `endpoint` is a URL | garde `length(min = 1)`, `url` |
| every `limit` ≥ 1; `cheap_tries` ≥ 1; `max_changed_lines` ≥ 1 | garde `range(min = 1)` |
| `exploring_share` in 0.0 to 0.5 | garde `range(min = 0.0, max = 0.5)` |
| `allowed_programs` has at least one entry | garde `length(min = 1)` |
| `stations.merge.limit` is exactly 1 | `Rule::MergeLimit` |
| `gate`, `merge`, `outcome` have no `tier` | `Rule::MachineStationTier` |
| `gate`, `merge`, `outcome` cannot be `enabled: false` | `Rule::MachineStationDisabled` |
| `plan`, `contract`, `implement`, `review` have a `tier` | `Rule::ModelStationNeedsTier` |
| `plan`, `contract`, `implement`, `review` have a non-blank `reason` and `metric` (Section 18, part 2) | `Rule::ScaffoldingUnjustified` |
| each allowed program is a bare name: not empty, no `/`, `\` or whitespace | `Rule::ProgramNotBare` |
| no allowed program is in `SHELLS` | `Rule::ShellInAllowList` |

- [ ] **Step 1: Write `examples/factory.yaml`** (starting values from the spec: 300 changed lines, 5% exploring share)

```yaml
# Scarlett factory settings. Everything here is temporary scaffolding:
# each model station says why it exists and which metric would justify removing it.
version: 1
tiers:
  cheap: { model: cheap-model-placeholder, endpoint: "http://127.0.0.1:8081/v1" }
  mid: { model: mid-model-placeholder, endpoint: "http://127.0.0.1:8082/v1" }
  smart: { model: smart-model-placeholder, endpoint: "https://smart.example.invalid/v1" }
stations:
  plan: { tier: smart, limit: 1, reason: "Cheap models choose weak bets", metric: bet_hit_rate }
  contract: { tier: smart, limit: 2, reason: "Cheap models write loose acceptance tests", metric: holdout_pass_rate }
  implement: { tier: cheap, limit: 4, reason: "Cheapest tier that passes the gate", metric: first_pass_yield }
  gate: { limit: 4 }
  review: { tier: mid, limit: 2, reason: "Catches what the gate cannot see", metric: escaped_defects_14d }
  merge: { limit: 1 }
  outcome: { limit: 1 }
escalation: { cheap_tries: 2 }
bead: { max_changed_lines: 300 }
routing: { exploring_share: 0.05 }
checks: { allowed_programs: [cargo, moon] }
```

Both example files end with a newline; the tests append lines to them.

- [ ] **Step 2: Write the failing tests in `scarlett-core/config/tests/spec_factory.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use scarlett_config::{ConfigError, Rule, parse_factory};
use scarlett_types::{Station, Tier};

const GOOD: &str = include_str!("../../../examples/factory.yaml");

fn rule_of(src: &str) -> Rule {
    match parse_factory(src, "factory.yaml") {
        Err(ConfigError::Rule { rule, .. }) => rule,
        other => panic!("expected a rule error, got {other:?}"),
    }
}

fn yaml_error(src: &str) -> String {
    match parse_factory(src, "factory.yaml") {
        Err(e @ ConfigError::Yaml { .. }) => format!("{:?}", e.report()),
        other => panic!("expected a YAML error, got {other:?}"),
    }
}

#[test]
fn spec_005_example_file_is_valid() {
    let cfg = parse_factory(GOOD, "factory.yaml").unwrap();
    assert_eq!(cfg.stations.get(Station::Implement).tier, Some(Tier::Cheap));
    assert_eq!(cfg.stations.merge.limit, 1);
    assert!(cfg.stations.gate.enabled);
    assert_eq!(cfg.bead.max_changed_lines, 300);
    assert_eq!(cfg.routing.exploring_share, 0.05);
    assert_eq!(cfg.checks.allowed_programs, ["cargo", "moon"]);
}

#[test]
fn spec_004_unknown_field_names_the_line() {
    let msg = yaml_error(&GOOD.replace("escalation:", "colour: pink\nescalation:"));
    assert!(msg.contains("unknown field `colour`"), "{msg}");
    assert!(msg.contains("factory.yaml:"), "{msg}");
}

#[test]
fn spec_004_duplicate_key_is_rejected() {
    let msg = yaml_error(&format!("{GOOD}routing: {{ exploring_share: 0.5 }}\n"));
    assert!(msg.contains("duplicate mapping key"), "{msg}");
}

#[test]
fn spec_004_missing_station_is_rejected() {
    let msg = yaml_error(&GOOD.replace("  outcome: { limit: 1 }\n", ""));
    assert!(msg.contains("missing field `outcome`"), "{msg}");
}

#[test]
fn spec_005_field_ranges() {
    assert!(yaml_error(&GOOD.replace("exploring_share: 0.05", "exploring_share: 0.9")).contains("routing.exploring_share"));
    assert!(yaml_error(&GOOD.replace("cheap_tries: 2", "cheap_tries: 0")).contains("escalation.cheap_tries"));
    assert!(yaml_error(&GOOD.replace("gate: { limit: 4 }", "gate: { limit: 0 }")).contains("stations.gate.limit"));
    assert!(yaml_error(&GOOD.replace("version: 1", "version: 2")).contains("version"));
    assert!(yaml_error(&GOOD.replace("\"http://127.0.0.1:8081/v1\"", "not-a-url")).contains("tiers.cheap.endpoint"));
}

#[test]
fn spec_005_cross_field_rules() {
    assert_eq!(rule_of(&GOOD.replace("merge: { limit: 1 }", "merge: { limit: 2 }")), Rule::MergeLimit);
    assert_eq!(rule_of(&GOOD.replace("gate: { limit: 4 }", "gate: { limit: 4, tier: mid }")), Rule::MachineStationTier);
    assert_eq!(rule_of(&GOOD.replace("gate: { limit: 4 }", "gate: { limit: 4, enabled: false }")), Rule::MachineStationDisabled);
    assert_eq!(rule_of(&GOOD.replace("review: { tier: mid, ", "review: { ")), Rule::ModelStationNeedsTier);
    assert_eq!(rule_of(&GOOD.replace(", metric: escaped_defects_14d", "")), Rule::ScaffoldingUnjustified);
    assert_eq!(rule_of(&GOOD.replace("reason: \"Catches what the gate cannot see\"", "reason: \"  \"")), Rule::ScaffoldingUnjustified);
}

#[test]
fn spec_007_allow_list_never_holds_a_shell_or_a_path() {
    assert_eq!(rule_of(&GOOD.replace("[cargo, moon]", "[cargo, bash]")), Rule::ShellInAllowList);
    assert_eq!(rule_of(&GOOD.replace("[cargo, moon]", "[cargo, env]")), Rule::ShellInAllowList);
    assert_eq!(rule_of(&GOOD.replace("[cargo, moon]", "[/usr/bin/cargo]")), Rule::ProgramNotBare);
    assert_eq!(rule_of(&GOOD.replace("[cargo, moon]", "[\"cargo test\"]")), Rule::ProgramNotBare);
}
```

- [ ] **Step 3: Run the tests and see them fail**

Run: `cargo nextest run -p scarlett-config`
Expected: build error, `unresolved import scarlett_config`.

- [ ] **Step 4: Implement `error.rs` and `factory.rs`** to the Interfaces block and the rules table.

`parse_factory` calls `serde_saphyr::from_str_valid::<FactoryConfig>(src)`, maps its error to `ConfigError::Yaml` (keeping `src` and `file`), then runs the cross-field rules in table order and returns the first that fails. `ConfigError::report` uses `serde_saphyr::miette::to_miette_report(&source, &src, &file)` for `Yaml` and `miette::miette!` for the other two. A model station's `tier`, `reason` and `metric` are checked even when it is `enabled: false`. Each `Rule` message names the YAML path and the rule; the one for `Rule::MergeLimit` reads exactly `stations.merge.limit must be exactly 1` (Task 6 tests that text).

- [ ] **Step 5: Run the tests and the guard rails**

Run: `cargo nextest run -p scarlett-config && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`
Expected: 7 tests pass; Clippy and fmt are silent.

- [ ] **Step 6: Commit**

```bash
git add scarlett-core/config examples/factory.yaml Cargo.lock
git commit -m "Add scarlett-config with validated factory.yaml"
```

---

### Task 3: The `goals.yaml` file, argv checks and schema export

**Files:**
- Create: `scarlett-core/config/src/goals.rs`, `examples/goals.yaml`
- Modify: `scarlett-core/config/src/lib.rs` (export the new items)
- Test: `scarlett-core/config/tests/spec_goals.rs`

**Interfaces:**
- Consumes: `Checks`, `ConfigError`, `Rule` from Task 2; `Domain`, `Direction`, `check_id` from Task 1.
- Produces:
  - `pub fn parse_goals(src: &str, file: &str, checks: &Checks) -> Result<GoalsFile, ConfigError>`
  - `pub fn load_goals(path: &std::path::Path, checks: &Checks) -> Result<GoalsFile, ConfigError>`
  - `pub struct GoalsFile { pub product: String, pub owner: String, pub budget: Budget, pub objectives: Vec<Objective> }`
  - `pub struct Budget { pub cheap_gpu_hours: f64, pub mid_calls: u32, pub smart_calls: u32 }` (per day)
  - `pub struct Objective { pub id: String, pub title: String, pub domain: Domain, pub stretch: bool, pub budget_share: f64, pub key_results: Vec<KeyResult> }`
  - `pub struct KeyResult { pub id: String, pub metric: String, pub baseline: f64, pub target: f64, pub direction: Direction, pub check: Check }`
  - `pub struct Check { pub program: String, pub args: Vec<String> /* default empty */ }`
  - `pub enum SchemaKind { Factory, Goals }` and `pub fn json_schema(kind: SchemaKind) -> serde_json::Value`

Rules:

| Rule | Where |
|---|---|
| `product`, `owner`, `title`, `metric` not empty | garde `length(min = 1)` |
| 1 to 5 objectives; each has at least 1 key result | garde `length(min = 1, max = 5)`, `length(min = 1)` |
| objective and key-result ids pass `check_id` | garde `custom` calling `scarlett_types::check_id` |
| `budget_share` in 0.0 to 1.0; `cheap_gpu_hours` ≥ 0 | garde `range` |
| ids are unique across objectives and key results together | `Rule::DuplicateId` |
| `direction: up` needs `target > baseline`; `down` needs `target < baseline` | `Rule::DirectionMismatch` |
| the sum of `budget_share` is at most 1.0 (tolerance 1e-9) | `Rule::BudgetShareSum` |
| `check.program` is a bare name | `Rule::ProgramNotBare` |
| `check.program` is in `checks.allowed_programs` | `Rule::ProgramNotAllowed` |

- [ ] **Step 1: Write `examples/goals.yaml`** (copied from Section 20 of the spec)

```yaml
product: example-rust-crate
owner: lewis
budget:            # per day
  cheap_gpu_hours: 40
  mid_calls: 300
  smart_calls: 30
objectives:
  - id: ex-o1
    title: Parser meets its spec, verified
    domain: core
    stretch: false
    budget_share: 0.4
    key_results:
      - id: ex-o1-kr1
        metric: spec_clauses_with_passing_tests_pct
        baseline: 62
        target: 100
        direction: up
        check: { program: cargo, args: [nextest, run, --profile, spec, --message-format, json] }
      - id: ex-o1-kr2
        metric: mutation_score_pct
        baseline: 55
        target: 90
        direction: up
        check: { program: cargo, args: [mutants, --json] }
      - id: ex-o1-kr3
        metric: parse_1mb_p50_us
        baseline: 900
        target: 400
        direction: down
        check: { program: cargo, args: [bench, --bench, parse, --, --save-baseline, ci] }
```

- [ ] **Step 2: Write the failing tests in `scarlett-core/config/tests/spec_goals.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use scarlett_config::{Checks, ConfigError, Rule, SchemaKind, json_schema, parse_goals};
use scarlett_types::{Direction, Domain};

const GOOD: &str = include_str!("../../../examples/goals.yaml");

fn checks() -> Checks {
    Checks { allowed_programs: vec!["cargo".into(), "moon".into()] }
}

fn rule_of(src: &str) -> Rule {
    match parse_goals(src, "goals.yaml", &checks()) {
        Err(ConfigError::Rule { rule, .. }) => rule,
        other => panic!("expected a rule error, got {other:?}"),
    }
}

#[test]
fn spec_006_example_file_is_valid() {
    let g = parse_goals(GOOD, "goals.yaml", &checks()).unwrap();
    assert_eq!(g.objectives.len(), 1);
    let o = &g.objectives[0];
    assert_eq!((o.domain, o.budget_share), (Domain::Core, 0.4));
    assert_eq!(o.key_results[2].direction, Direction::Down);
    assert_eq!(o.key_results[0].check.program, "cargo");
    assert_eq!(o.key_results[1].check.args, ["mutants", "--json"]);
}

#[test]
fn spec_006_cross_field_rules() {
    assert_eq!(rule_of(&GOOD.replace("id: ex-o1-kr2", "id: ex-o1-kr1")), Rule::DuplicateId);
    assert_eq!(rule_of(&GOOD.replace("id: ex-o1-kr3", "id: ex-o1")), Rule::DuplicateId);
    assert_eq!(rule_of(&GOOD.replace("target: 400", "target: 950")), Rule::DirectionMismatch);
    assert_eq!(rule_of(&GOOD.replace("target: 100", "target: 62")), Rule::DirectionMismatch);
    let two = format!("{GOOD}  - id: ex-o2\n    title: Second\n    domain: platform\n    stretch: true\n    budget_share: 0.7\n    key_results:\n      - {{ id: ex-o2-kr1, metric: m, baseline: 0, target: 1, direction: up, check: {{ program: cargo }} }}\n");
    assert_eq!(rule_of(&two), Rule::BudgetShareSum);
}

#[test]
fn spec_006_field_rules_name_the_path() {
    let err = |src: String| match parse_goals(&src, "goals.yaml", &checks()) {
        Err(e @ ConfigError::Yaml { .. }) => format!("{:?}", e.report()),
        other => panic!("expected a YAML error, got {other:?}"),
    };
    assert!(err(GOOD.replace("id: ex-o1\n", "id: Ex_O1\n")).contains("objectives[0].id"));
    assert!(err(GOOD.replace("budget_share: 0.4", "budget_share: 1.4")).contains("budget_share"));
    assert!(err(GOOD.replace("domain: core", "domain: sideways")).contains("sideways"));
    assert!(err(GOOD.replace("check: { program: cargo, args: [mutants, --json] }", "check: \"cargo mutants --json\"")).contains("goals.yaml:"));
}

#[test]
fn spec_007_check_is_a_bare_allowed_program() {
    assert_eq!(rule_of(&GOOD.replace("program: cargo, args: [mutants", "program: bash, args: [-c")), Rule::ProgramNotAllowed);
    assert_eq!(rule_of(&GOOD.replace("program: cargo, args: [mutants", "program: ./run.sh, args: [x")), Rule::ProgramNotBare);
    assert_eq!(rule_of(&GOOD.replace("program: cargo, args: [mutants", "program: \"cargo mutants\", args: [x")), Rule::ProgramNotBare);
}

#[test]
fn spec_004_schemas_describe_both_files() {
    let f = json_schema(SchemaKind::Factory);
    let g = json_schema(SchemaKind::Goals);
    assert!(f["properties"]["stations"].is_object());
    assert!(g["properties"]["objectives"].is_object());
    assert!(serde_json::to_string(&g).unwrap().contains("\"down\""));
}
```

- [ ] **Step 3: Run the tests and see them fail**

Run: `cargo nextest run -p scarlett-config -E 'binary(spec_goals)'`
Expected: build error, `unresolved import scarlett_config::parse_goals`.

- [ ] **Step 4: Implement `goals.rs`** to the Interfaces block and the rules table.

Same shape as Task 2: `serde_saphyr::from_str_valid`, then cross-field rules in table order. `json_schema` returns `serde_json::to_value(schemars::schema_for!(T))`. Arguments are never inspected or rewritten: they are passed on exactly as written.

- [ ] **Step 5: Run the tests and the guard rails**

Run: `cargo nextest run -p scarlett-config && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`
Expected: 12 tests pass; Clippy and fmt are silent.

- [ ] **Step 6: Commit**

```bash
git add scarlett-core/config examples/goals.yaml
git commit -m "Add validated goals.yaml with argv checks and schema export"
```

---

### Task 4: `scarlett-log`, the append-only event store

**Files:**
- Create: `scarlett-core/log/Cargo.toml`, `scarlett-core/log/migrations/0001_event_log.sql`, `scarlett-core/log/src/{lib,error,store}.rs`
- Test: `scarlett-core/log/tests/spec_store.rs`

**Interfaces:**
- Consumes: `NewBead`, `NewEvent`, `Event`, `EventKind`, `BeadId`, `FlowItem` and the code enums from Task 1.
- Produces:
  - `pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");`
  - `pub struct Log` with
    - `pub async fn connect(database_url: &str) -> Result<Log, LogError>` (5 second acquire timeout)
    - `pub fn from_pool(pool: sqlx::PgPool) -> Log`
    - `pub async fn migrate(&self) -> Result<(), LogError>`
    - `pub async fn insert_bead(&self, bead: &NewBead) -> Result<Appended, LogError>`
    - `pub async fn append(&self, ev: &NewEvent) -> Result<Appended, LogError>`
    - `pub async fn flow_input(&self, window: Window) -> Result<FlowInput, LogError>`
  - `pub enum Appended { New(i64), Duplicate }` deriving `Debug, Clone, Copy, PartialEq, Eq` (`insert_bead` returns `New(0)` for a new bead)
  - `pub struct Window { pub since: jiff::Timestamp, pub until: jiff::Timestamp }` deriving `Debug, Clone, Copy, PartialEq`
  - `pub struct FlowInput { pub events: Vec<Event>, pub flow_items: BTreeMap<BeadId, FlowItem> }` deriving `Debug, Clone`
  - `pub enum LogError { Unavailable { target: String }, UnknownBead(BeadId), Corrupt { table: &'static str, id: String, reason: String }, Db(sqlx::Error) }`; `Unavailable` displays as `database unreachable at {target}`, where `target` is `host:port/database`.

- [ ] **Step 1: Write the migration `scarlett-core/log/migrations/0001_event_log.sql`**

The four tables are the spec's (Section 20), placed in schema `scarlett`. Additions needed by Section 18 part 7 and by crash-safe replay are marked.

```sql
create schema if not exists scarlett;

create table scarlett.bead (
  id text primary key,
  product text not null,
  objective_id text, kr_id text,
  hypothesis text not null,
  flow_item text not null check (flow_item in ('feature','defect','risk','debt','improvement')),
  plan_type text not null check (plan_type in ('planned','unplanned','canceled','aged')),
  domain text not null check (domain in ('incubation','transformation','core','platform')),
  difficulty text,
  start_tier text not null check (start_tier in ('cheap','mid','smart')),
  parent_bead text references scarlett.bead(id),
  variant_group text,
  contract_version int not null default 0,
  created_at timestamptz not null
);

create table scarlett.event (
  id bigserial primary key,
  bead_id text not null references scarlett.bead(id),
  at timestamptz not null,
  station text not null check (station in ('plan','contract','implement','gate','review','merge','outcome')),
  kind text not null check (kind in ('enter','start','wait','done','fail','escalate','cancel')),
  attempt int not null default 1 check (attempt >= 1),            -- added
  tier text check (tier in ('cheap','mid','smart')),
  lane text, model text,
  cause text check (cause in ('contract_ambiguous','contract_wrong','model_capability','missing_context',
    'flaky_test','env_failure','merge_conflict','wrong_route','review_disagreement','hypothesis_refuted')),
  evidence text check (evidence in ('tested','property_tested','fuzzed','model_checked','proven')),  -- added
  near_miss boolean not null default false,                       -- added
  cost_gpu_s real not null default 0, cost_tokens int not null default 0, cost_usd real not null default 0,
  detail jsonb not null default 'null',
  idem_key text not null unique,                                  -- added
  constraint fail_has_cause check ((kind = 'fail') = (cause is not null))
);
create index event_bead_at on scarlett.event (bead_id, at, id);
create index event_at on scarlett.event (at);

create function scarlett.reject_change() returns trigger language plpgsql as $$
begin
  raise exception 'scarlett.event is append-only' using errcode = 'SC001';
end $$;
create trigger event_append_only before update or delete on scarlett.event
  for each row execute function scarlett.reject_change();
create trigger event_no_truncate before truncate on scarlett.event
  for each statement execute function scarlett.reject_change();

create table scarlett.outcome_sample (
  kr_id text not null, commit text not null, bead_id text references scarlett.bead(id),
  value real not null, at timestamptz not null
);

create table scarlett.budget_ledger (
  node text not null, tier text not null, period date not null,
  limit_amount real not null, spent real not null default 0,
  primary key (node, tier, period)
);
```

- [ ] **Step 2: Write the failing tests in `scarlett-core/log/tests/spec_store.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use jiff::{Timestamp, ToSpan};
use scarlett_log::{Appended, Log, LogError, Window};
use scarlett_types::*;
use sqlx::PgPool;

fn t(s: i64) -> Timestamp {
    "2026-12-13T00:00:00Z".parse::<Timestamp>().unwrap() + s.seconds()
}

fn bead(id: &str) -> NewBead {
    NewBead::builder()
        .id(BeadId::parse(id).unwrap())
        .product("example".into())
        .hypothesis("Tightening the parser raises spec coverage".into())
        .flow_item(FlowItem::Feature)
        .plan_type(PlanType::Planned)
        .domain(Domain::Core)
        .start_tier(Tier::Cheap)
        .contract_version(1)
        .created_at(t(0))
        .build()
}

fn ev(id: &str, station: Station, kind: EventKind, at: i64) -> NewEvent {
    NewEvent::builder().bead_id(BeadId::parse(id).unwrap()).at(t(at)).station(station).kind(kind).build()
}

fn sqlstate(e: sqlx::Error) -> String {
    e.as_database_error().and_then(|d| d.code()).map(|c| c.to_string()).unwrap_or_default()
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("select count(*) from scarlett.event").fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrator = "scarlett_log::MIGRATOR")]
async fn spec_008_update_delete_truncate_are_rejected(pool: PgPool) {
    let log = Log::from_pool(pool.clone());
    log.insert_bead(&bead("vb-1")).await.unwrap();
    log.append(&ev("vb-1", Station::Contract, EventKind::Enter, 0)).await.unwrap();
    for sql in [
        "update scarlett.event set station = 'gate'",
        "delete from scarlett.event",
        "truncate scarlett.event",
    ] {
        let err = sqlx::query(sql).execute(&pool).await.unwrap_err();
        assert_eq!(sqlstate(err), "SC001", "{sql}");
    }
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test(migrator = "scarlett_log::MIGRATOR")]
async fn spec_009_appending_twice_stores_once(pool: PgPool) {
    let log = Log::from_pool(pool.clone());
    assert!(matches!(log.insert_bead(&bead("vb-1")).await.unwrap(), Appended::New(_)));
    assert_eq!(log.insert_bead(&bead("vb-1")).await.unwrap(), Appended::Duplicate);
    let e = ev("vb-1", Station::Implement, EventKind::Start, 5);
    assert!(matches!(log.append(&e).await.unwrap(), Appended::New(id) if id > 0));
    assert_eq!(log.append(&e).await.unwrap(), Appended::Duplicate);
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test(migrator = "scarlett_log::MIGRATOR")]
async fn spec_003_database_rejects_fail_without_cause(pool: PgPool) {
    Log::from_pool(pool.clone()).insert_bead(&bead("vb-1")).await.unwrap();
    let err = sqlx::query(
        "insert into scarlett.event (bead_id, at, station, kind, idem_key) values ('vb-1', now(), 'gate', 'fail', 'k1')",
    )
    .execute(&pool).await.unwrap_err();
    assert_eq!(sqlstate(err), "23514");
}

#[sqlx::test(migrator = "scarlett_log::MIGRATOR")]
async fn spec_009_unknown_bead_is_a_typed_error(pool: PgPool) {
    let err = Log::from_pool(pool).append(&ev("ghost", Station::Plan, EventKind::Enter, 0)).await.unwrap_err();
    assert!(matches!(err, LogError::UnknownBead(id) if id.as_str() == "ghost"));
}

#[sqlx::test(migrator = "scarlett_log::MIGRATOR")]
async fn spec_010_events_round_trip_with_every_field(pool: PgPool) {
    let log = Log::from_pool(pool);
    log.insert_bead(&bead("vb-1")).await.unwrap();
    let mut e = ev("vb-1", Station::Gate, EventKind::Fail { cause: FailureClass::FlakyTest }, 30);
    e.attempt = 2;
    e.tier = Some(Tier::Mid);
    e.lane = Some("lane-a".into());
    e.model = Some("mid-model-placeholder".into());
    e.evidence = Some(EvidenceLevel::PropertyTested);
    e.near_miss = true;
    e.cost = Cost { gpu_s: 1.5, tokens: 1200, usd: 0.25 };
    e.detail = serde_json::json!({ "clause": "SPEC-021" });
    log.append(&e).await.unwrap();
    let input = log.flow_input(Window { since: t(0), until: t(60) }).await.unwrap();
    assert_eq!(input.events.len(), 1);
    assert_eq!(input.events[0].body, e);
    assert_eq!(input.flow_items[&e.bead_id], FlowItem::Feature);
}

#[sqlx::test(migrator = "scarlett_log::MIGRATOR")]
async fn spec_010_flow_input_keeps_stale_unfinished_beads(pool: PgPool) {
    let log = Log::from_pool(pool);
    for id in ["stuck", "merged-long-ago", "fresh", "future"] {
        log.insert_bead(&bead(id)).await.unwrap();
    }
    let three_days = -3 * 86_400;
    log.append(&ev("stuck", Station::Contract, EventKind::Enter, three_days)).await.unwrap();
    log.append(&ev("merged-long-ago", Station::Contract, EventKind::Enter, three_days)).await.unwrap();
    log.append(&ev("merged-long-ago", Station::Merge, EventKind::Done, three_days + 60)).await.unwrap();
    log.append(&ev("fresh", Station::Contract, EventKind::Enter, 10)).await.unwrap();
    log.append(&ev("future", Station::Contract, EventKind::Enter, 500)).await.unwrap();
    let input = log.flow_input(Window { since: t(0), until: t(100) }).await.unwrap();
    let ids: Vec<&str> = input.events.iter().map(|e| e.body.bead_id.as_str()).collect();
    assert_eq!(ids, ["fresh", "stuck"]);
}

#[tokio::test]
async fn spec_012_unreachable_database_hides_the_password() {
    let err = match Log::connect("postgres://factory:sekrit@127.0.0.1:1/factory").await {
        Err(e) => e,
        Ok(_) => panic!("port 1 should refuse"),
    };
    assert!(matches!(err, LogError::Unavailable { .. }));
    let msg = err.to_string();
    assert_eq!(msg, "database unreachable at 127.0.0.1:1/factory");
    assert!(!format!("{err:?}").contains("sekrit"));
}
```

- [ ] **Step 3: Run the tests and see them fail**

Run: `cargo nextest run -p scarlett-log`
Expected: build error, `unresolved import scarlett_log`.

- [ ] **Step 4: Implement `error.rs` and `store.rs`** to the Interfaces block.

- `append`: `insert into scarlett.event (...) values (...) on conflict (idem_key) do nothing returning id`; no row back means `Appended::Duplicate`. A foreign-key violation (SQLSTATE `23503`) maps to `LogError::UnknownBead`. `insert_bead` does the same with `on conflict (id) do nothing`.
- Enums are bound as their strum strings and read back with `FromStr` or `EventKind::from_parts`; a value that fails to parse is `LogError::Corrupt`, never a panic. Timestamps are bound with `jiff_sqlx::ToSqlx` and read as `jiff_sqlx::Timestamp`.
- `connect`: parse the URL with `sqlx::postgres::PgConnectOptions::from_str` and build `target` from its `get_host`, `get_port` and `get_database`. Any connect or pool-timeout error becomes `Unavailable { target }`. `LogError::Db` must not embed the URL.
- `flow_input` uses exactly this selection, so a bead that has waited for days is never dropped:

```sql
select e.*, b.flow_item
from scarlett.event e
join scarlett.bead b on b.id = e.bead_id
where e.at <= $2
  and e.bead_id in (
    select bead_id from scarlett.event where at >= $1 and at <= $2
    union
    select b2.id from scarlett.bead b2
    where not exists (
      select 1 from scarlett.event x
      where x.bead_id = b2.id and x.at <= $2
        and ((x.station = 'merge' and x.kind = 'done') or x.kind = 'cancel'))
      and exists (select 1 from scarlett.event y where y.bead_id = b2.id and y.at <= $2)
  )
order by e.bead_id, e.at, e.id
```

- [ ] **Step 5: Run the tests and the guard rails**

Run: `cargo nextest run -p scarlett-log && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`
Expected: 7 tests pass; Clippy and fmt are silent.

- [ ] **Step 6: Commit**

```bash
git add scarlett-core/log Cargo.lock
git commit -m "Add scarlett-log with append-only, idempotent event store"
```

---

### Task 5: The flow calculation

**Files:**
- Create: `scarlett-core/log/src/flow.rs`
- Modify: `scarlett-core/log/src/lib.rs` (export the new items)
- Test: `scarlett-core/log/tests/spec_flow.rs`

**Interfaces:**
- Consumes: `FlowInput`, `Window` from Task 4; `Event`, `Station`, `FlowItem` from Task 1.
- Produces:
  - `pub fn compute_flow(input: &FlowInput, window: Window) -> FlowReport` (pure; `flow.rs` does not import sqlx)
  - `pub struct FlowReport { pub window: Window, pub merged: u32, pub velocity: BTreeMap<FlowItem, u32>, pub flow_time_p50_s: Option<f64>, pub flow_time_p85_s: Option<f64>, pub efficiency: Option<f64>, pub load: BTreeMap<Station, u32>, pub wait_s: BTreeMap<Station, f64>, pub constraint: Option<Station> }` deriving `Serialize, Debug, Clone, PartialEq`. The three maps always hold every variant as a key. `Window` gains `Serialize`.

The algorithm (the signature and tests do not fix it, so it is fixed here):

1. Drop events with `at > window.until` and events whose bead is absent from `flow_items`. Group by bead in a `BTreeMap`, so sums are added in the same order every time. Sort each group by `(at, id)`.
2. Per bead: `entered` is the time of its first `contract`/`enter`. `merged_at` is the time of its first `merge`/`done`. `canceled` is true if it has any `cancel`.
3. Per bead, walk the events with two optional marks per station, `waiting_since` and `active_since`:
   - Every event first closes any open marks at every *other* station, at that event's time (the bead has moved on).
   - `enter` or `wait`: close `active_since` if set; set `waiting_since` if not set.
   - `start`: close `waiting_since` if set; set `active_since` (closing a previous one first).
   - `done`, `fail`, `escalate`, `cancel`: close both.
   - After the last event, close anything still open at `window.until`.
   - Closing a wait mark yields a wait interval; closing an active mark yields an active interval. A length is `max(0, end − start)` in seconds.
4. A bead is *merged in the window* when `since <= merged_at <= until`. `merged` counts them. `velocity[item]` counts them by flow item.
5. Flow time of a merged-in-window bead with `entered` set is `max(0, merged_at − entered)`. `flow_time_p50_s` and `flow_time_p85_s` are nearest-rank percentiles of those values: sort ascending and take index `ceil(p × n) − 1`. Both are `None` when there are none.
6. `efficiency` is the sum of active intervals over those same beads, each clipped to that bead's `entered..merged_at`, divided by the sum of their flow times, clamped to `0.0..=1.0`. `None` when the divisor is 0.
7. `wait_s[station]` is the sum, over all beads, of wait intervals at that station clipped to the window (`max(start, since)` to `min(end, until)`).
8. A bead is *in flight* when `entered` is set, it is not canceled, and it has no `merged_at`. `load[station]` counts in-flight beads by the station of their last event.
9. `constraint` is the station with the largest `wait_s`. On a tie, the earlier station in pipeline order. `None` when every wait is 0.

- [ ] **Step 1: Write the failing tests in `scarlett-core/log/tests/spec_flow.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use std::collections::BTreeMap;

use jiff::{Timestamp, ToSpan};
use proptest::prelude::*;
use scarlett_log::{FlowInput, FlowReport, Window, compute_flow};
use scarlett_types::*;
use strum::VariantArray;

fn t(s: i64) -> Timestamp {
    "2026-12-13T00:00:00Z".parse::<Timestamp>().unwrap() + s.seconds()
}

fn ev(id: i64, bead: &str, station: Station, kind: EventKind, at: i64) -> Event {
    let body = NewEvent::builder().bead_id(BeadId::parse(bead).unwrap()).at(t(at)).station(station).kind(kind).build();
    Event { id, body }
}

fn input(events: Vec<Event>, items: &[(&str, FlowItem)]) -> FlowInput {
    let flow_items = items.iter().map(|(b, f)| (BeadId::parse(b).unwrap(), *f)).collect();
    FlowInput { events, flow_items }
}

const WIN: fn() -> Window = || Window { since: t(-3600), until: t(2000) };

/// Bead `a` runs the whole line; bead `b` starts its contract and stalls.
fn worked_example() -> FlowInput {
    use EventKind::*;
    use Station::*;
    let rows = [
        ("a", Contract, Enter, 0), ("a", Contract, Start, 10), ("a", Contract, Done, 70),
        ("a", Implement, Enter, 70), ("a", Implement, Start, 100), ("a", Implement, Done, 400),
        ("a", Gate, Enter, 400), ("a", Gate, Start, 400), ("a", Gate, Done, 460),
        ("a", Review, Enter, 460), ("a", Review, Start, 760), ("a", Review, Done, 820),
        ("a", Merge, Enter, 820), ("a", Merge, Start, 1000), ("a", Merge, Done, 1020),
        ("b", Contract, Enter, 100), ("b", Contract, Start, 200),
    ];
    let events = rows.iter().enumerate().map(|(i, (b, s, k, at))| ev(i as i64 + 1, b, *s, *k, *at)).collect();
    input(events, &[("a", FlowItem::Feature), ("b", FlowItem::Defect)])
}

#[test]
fn spec_010_worked_example() {
    let r = compute_flow(&worked_example(), WIN());
    assert_eq!(r.merged, 1);
    assert_eq!(r.velocity[&FlowItem::Feature], 1);
    assert_eq!(r.velocity[&FlowItem::Defect], 0);
    assert_eq!(r.flow_time_p50_s, Some(1020.0));
    assert_eq!(r.flow_time_p85_s, Some(1020.0));
    assert!((r.efficiency.unwrap() - 500.0 / 1020.0).abs() < 1e-9);
    assert_eq!(r.wait_s[&Station::Contract], 110.0);
    assert_eq!(r.wait_s[&Station::Implement], 30.0);
    assert_eq!(r.wait_s[&Station::Gate], 0.0);
    assert_eq!(r.wait_s[&Station::Review], 300.0);
    assert_eq!(r.wait_s[&Station::Merge], 180.0);
    assert_eq!(r.constraint, Some(Station::Review));
    assert_eq!(r.load[&Station::Contract], 1);
    assert_eq!(r.load.values().sum::<u32>(), 1);
}

#[test]
fn spec_010_percentiles_are_nearest_rank() {
    let mut events = Vec::new();
    let mut items = Vec::new();
    let names = ["p", "q", "r", "s"];
    for (i, secs) in [10, 20, 30, 40].into_iter().enumerate() {
        events.push(ev(i as i64 * 2 + 1, names[i], Station::Contract, EventKind::Enter, 0));
        events.push(ev(i as i64 * 2 + 2, names[i], Station::Merge, EventKind::Done, secs));
        items.push((names[i], FlowItem::Debt));
    }
    let r = compute_flow(&input(events, &items), WIN());
    assert_eq!((r.merged, r.flow_time_p50_s, r.flow_time_p85_s), (4, Some(20.0), Some(40.0)));
    assert_eq!(r.velocity[&FlowItem::Debt], 4);
}

#[test]
fn spec_010_wait_is_clipped_to_the_window_and_ties_pick_the_earlier_station() {
    use EventKind::*;
    let events = vec![
        ev(1, "a", Station::Contract, Enter, -4000),
        ev(2, "a", Station::Contract, Start, -3500),
        ev(3, "a", Station::Contract, Done, -3500),
        ev(4, "a", Station::Review, Enter, 0),
        ev(5, "a", Station::Review, Start, 100),
    ];
    let r = compute_flow(&input(events, &[("a", FlowItem::Risk)]), WIN());
    assert_eq!(r.wait_s[&Station::Contract], 100.0); // 500 s waited, 100 s inside the window
    assert_eq!(r.wait_s[&Station::Review], 100.0);
    assert_eq!(r.constraint, Some(Station::Contract));
}

#[test]
fn spec_011_empty_input_gives_zeros_and_valid_json() {
    let r = compute_flow(&input(vec![], &[]), WIN());
    assert_eq!((r.merged, r.flow_time_p50_s, r.efficiency, r.constraint), (0, None, None, None));
    assert_eq!(r.velocity.len(), FlowItem::VARIANTS.len());
    assert_eq!(r.load.len(), Station::VARIANTS.len());
    assert_eq!(r.wait_s.len(), Station::VARIANTS.len());
    let json = serde_json::to_string(&r).unwrap();
    assert!(!json.contains("NaN") && json.contains("\"flow_time_p50_s\":null"));
}

#[test]
fn spec_011_done_stamped_before_start_is_zero_not_negative() {
    use EventKind::*;
    let events = vec![
        ev(1, "a", Station::Contract, Enter, 0),
        ev(2, "a", Station::Contract, Start, 50),
        ev(3, "a", Station::Contract, Done, 40),
        ev(4, "a", Station::Merge, Done, 30),
    ];
    let r = compute_flow(&input(events, &[("a", FlowItem::Feature)]), WIN());
    assert_eq!(r.merged, 1);
    assert!(r.flow_time_p50_s.unwrap() >= 0.0);
    assert!(r.wait_s.values().all(|w| *w >= 0.0));
    assert!(r.efficiency.is_none_or(|e| (0.0..=1.0).contains(&e)));
}

#[test]
fn spec_011_unfinished_start_is_closed_at_the_window_end() {
    use EventKind::*;
    let events = vec![
        ev(1, "a", Station::Contract, Enter, 0),
        ev(2, "a", Station::Implement, Enter, 100),
    ];
    let r = compute_flow(&input(events, &[("a", FlowItem::Feature)]), WIN());
    assert_eq!(r.wait_s[&Station::Implement], 1900.0);
    assert_eq!(r.load[&Station::Implement], 1);
}

fn arb_kind() -> impl Strategy<Value = EventKind> {
    prop_oneof![
        Just(EventKind::Enter), Just(EventKind::Start), Just(EventKind::Wait), Just(EventKind::Done),
        Just(EventKind::Fail { cause: FailureClass::EnvFailure }), Just(EventKind::Escalate), Just(EventKind::Cancel),
    ]
}

fn arb_input() -> impl Strategy<Value = FlowInput> {
    let row = (0usize..4, 0usize..7, arb_kind(), -10_000i64..10_000);
    prop::collection::vec(row, 0..60).prop_map(|rows| {
        let beads = ["a", "b", "c", "d"];
        let events = rows.iter().enumerate()
            .map(|(i, (b, s, k, at))| ev(i as i64 + 1, beads[*b], Station::VARIANTS[*s], *k, *at))
            .collect();
        let items: Vec<_> = beads.iter().map(|b| (*b, FlowItem::Feature)).collect();
        input(events, &items)
    })
}

fn sane(r: &FlowReport) -> bool {
    let ok = |x: f64| x.is_finite() && x >= 0.0;
    r.wait_s.values().all(|w| ok(*w))
        && r.flow_time_p50_s.is_none_or(ok)
        && r.flow_time_p85_s.is_none_or(ok)
        && r.efficiency.is_none_or(|e| (0.0..=1.0).contains(&e))
        && r.velocity.values().sum::<u32>() == r.merged
        && r.load.values().sum::<u32>() <= 4
}

proptest! {
    #[test]
    fn spec_011_any_event_list_gives_a_sane_report(inp in arb_input()) {
        prop_assert!(sane(&compute_flow(&inp, Window { since: t(-5000), until: t(5000) })));
    }

    #[test]
    fn spec_011_input_order_does_not_matter(inp in arb_input(), seed in any::<u64>()) {
        let win = Window { since: t(-5000), until: t(5000) };
        let mut shuffled = inp.events.clone();
        let n = shuffled.len().max(1);
        shuffled.rotate_left((seed as usize) % n);
        shuffled.reverse();
        let other = FlowInput { events: shuffled, flow_items: BTreeMap::clone(&inp.flow_items) };
        prop_assert_eq!(compute_flow(&inp, win), compute_flow(&other, win));
    }
}
```

- [ ] **Step 2: Run the tests and see them fail**

Run: `cargo nextest run -p scarlett-log -E 'binary(spec_flow)'`
Expected: build error, `unresolved import scarlett_log::compute_flow`.

- [ ] **Step 3: Implement `compute_flow`** in `flow.rs`, following the nine numbered rules above. Seconds come from `jiff::Timestamp::duration_since(..).as_secs_f64()`.

- [ ] **Step 4: Run the tests and the guard rails**

Run: `cargo nextest run -p scarlett-log && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check`
Expected: 15 tests pass (7 store, 8 flow); Clippy and fmt are silent.

- [ ] **Step 5: Commit**

```bash
git add scarlett-core/log
git commit -m "Add pure flow calculation over the event log"
```

---

### Task 6: The `scarlett` command line

**Files:**
- Create: `scarlett/cli/Cargo.toml` (package `scarlett-cli`, `[[bin]] name = "scarlett"`), `scarlett/cli/src/{main,lib,render}.rs`
- Modify: `README.md` (add a "Rust workspace" section)
- Test: `scarlett/cli/tests/spec_cli.rs`

**Interfaces:**
- Consumes: `load_factory`, `load_goals`, `json_schema`, `SchemaKind`, `ConfigError::report` (Tasks 2 and 3); `Log`, `Window`, `LogError`, `compute_flow`, `FlowReport` (Tasks 4 and 5).
- Produces:
  - Commands:
    - `scarlett config check --factory <path> [--goals <path>]` prints `ok` and exits 0, or prints the miette report to stderr and exits 2.
    - `scarlett config schema <factory|goals>` prints the JSON Schema.
    - `scarlett db migrate` runs the migrations.
    - `scarlett report flow [--hours <n, default 24>] [--json]` prints the flow report for the last `n` hours.
    - `db` and `report` read `--database-url` or the `DATABASE_URL` environment variable (clap `env`).
  - `pub fn render_flow(report: &FlowReport, json: bool) -> String` in `render.rs`
  - Exit codes: 0 success; 2 invalid config or usage (clap's own usage errors already exit 2); 3 `LogError::Unavailable`; 1 anything else.

Text layout for `render_flow(_, false)`. Durations use jiff's friendly format (`format!("{:#}", jiff::SignedDuration::from_secs(n))`), a missing value prints `n/a`, efficiency prints as a whole percent:

```
Flow report  2026-12-12T23:00:00Z .. 2026-12-13T00:33:20Z
merged       1  (feature 1, defect 0, risk 0, debt 0, improvement 0)
flow time    p50 17m  p85 17m
efficiency   49%
constraint   review

station     load  wait
plan           0  0s
contract       1  1m 50s
implement      0  30s
gate           0  0s
review         0  5m
merge          0  3m
outcome        0  0s
```

- [ ] **Step 1: Write the failing tests in `scarlett/cli/tests/spec_cli.rs`**

```rust
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
use std::io::Write;

use assert_cmd::Command;
use jiff::{Timestamp, ToSpan};
use scarlett_log::{Log, Window, compute_flow};
use scarlett_types::*;

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn scarlett() -> Command {
    let mut c = Command::cargo_bin("scarlett").unwrap();
    c.env_remove("DATABASE_URL");
    c
}

#[test]
fn spec_012_config_check_accepts_the_examples() {
    scarlett()
        .args(["config", "check", "--factory"]).arg(format!("{ROOT}/examples/factory.yaml"))
        .arg("--goals").arg(format!("{ROOT}/examples/goals.yaml"))
        .assert().success().stdout("ok\n");
}

#[test]
fn spec_012_invalid_config_exits_2_and_names_the_rule() {
    let src = std::fs::read_to_string(format!("{ROOT}/examples/factory.yaml")).unwrap();
    let mut f = tempfile::NamedTempFile::new().unwrap();
    f.write_all(src.replace("merge: { limit: 1 }", "merge: { limit: 2 }").as_bytes()).unwrap();
    let out = scarlett().args(["config", "check", "--factory"]).arg(f.path()).assert().code(2);
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(stderr.contains("merge") && stderr.contains("exactly 1"), "{stderr}");
}

#[test]
fn spec_012_missing_file_exits_2() {
    scarlett().args(["config", "check", "--factory", "/no/such/factory.yaml"]).assert().code(2);
}

#[test]
fn spec_012_schema_is_json() {
    let out = scarlett().args(["config", "schema", "goals"]).assert().success();
    let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert!(v["properties"]["objectives"].is_object());
}

#[test]
fn spec_012_database_down_exits_3_without_the_password() {
    let out = scarlett()
        .args(["report", "flow", "--database-url", "postgres://factory:sekrit@127.0.0.1:1/factory"])
        .assert().code(3);
    let stderr = String::from_utf8_lossy(&out.get_output().stderr).to_string();
    assert!(stderr.contains("database unreachable at 127.0.0.1:1/factory"), "{stderr}");
    assert!(!stderr.contains("sekrit"));
}

#[test]
fn spec_012_no_database_url_is_a_usage_error() {
    scarlett().args(["report", "flow"]).assert().code(2);
}

fn fixed_report() -> scarlett_log::FlowReport {
    let t = |s: i64| "2026-12-13T00:00:00Z".parse::<Timestamp>().unwrap() + s.seconds();
    use EventKind::*;
    use Station::*;
    let rows = [
        ("a", Contract, Enter, 0), ("a", Contract, Start, 10), ("a", Contract, Done, 70),
        ("a", Implement, Enter, 70), ("a", Implement, Start, 100), ("a", Implement, Done, 400),
        ("a", Gate, Enter, 400), ("a", Gate, Start, 400), ("a", Gate, Done, 460),
        ("a", Review, Enter, 460), ("a", Review, Start, 760), ("a", Review, Done, 820),
        ("a", Merge, Enter, 820), ("a", Merge, Start, 1000), ("a", Merge, Done, 1020),
        ("b", Contract, Enter, 100), ("b", Contract, Start, 200),
    ];
    let events = rows.iter().enumerate().map(|(i, (b, s, k, at))| Event {
        id: i as i64 + 1,
        body: NewEvent::builder().bead_id(BeadId::parse(b).unwrap()).at(t(*at)).station(*s).kind(*k).build(),
    }).collect();
    let flow_items = [("a", FlowItem::Feature), ("b", FlowItem::Defect)]
        .into_iter().map(|(b, f)| (BeadId::parse(b).unwrap(), f)).collect();
    compute_flow(&scarlett_log::FlowInput { events, flow_items }, Window { since: t(-3600), until: t(2000) })
}

#[test]
fn spec_010_text_report_snapshot() {
    insta::assert_snapshot!(scarlett_cli::render_flow(&fixed_report(), false));
}

#[test]
fn spec_011_empty_report_prints_na_and_valid_json() {
    let t: Timestamp = "2026-12-13T00:00:00Z".parse().unwrap();
    let empty = compute_flow(&scarlett_log::FlowInput { events: vec![], flow_items: Default::default() }, Window { since: t, until: t });
    let text = scarlett_cli::render_flow(&empty, false);
    assert!(text.contains("flow time    p50 n/a  p85 n/a") && text.contains("efficiency   n/a") && text.contains("constraint   n/a"), "{text}");
    let v: serde_json::Value = serde_json::from_str(&scarlett_cli::render_flow(&empty, true)).unwrap();
    assert_eq!(v["merged"], 0);
    assert!(v["efficiency"].is_null());
}

#[sqlx::test(migrator = "scarlett_log::MIGRATOR")]
async fn spec_012_report_flow_end_to_end(pool: sqlx::PgPool) {
    let log = Log::from_pool(pool.clone());
    let now = Timestamp::now();
    let id = BeadId::parse("vb-1").unwrap();
    log.insert_bead(&NewBead::builder().id(id.clone()).product("example".into()).hypothesis("h".into())
        .flow_item(FlowItem::Feature).plan_type(PlanType::Planned).domain(Domain::Core)
        .start_tier(Tier::Cheap).contract_version(1).created_at(now).build()).await.unwrap();
    for (station, kind, ago) in [(Station::Contract, EventKind::Enter, 600), (Station::Merge, EventKind::Done, 60)] {
        log.append(&NewEvent::builder().bead_id(id.clone()).at(now - ago.seconds()).station(station).kind(kind).build()).await.unwrap();
    }
    // The test database has its own name; reuse the credentials from DATABASE_URL.
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL").unwrap()).unwrap();
    url.set_path(pool.connect_options().get_database().unwrap());
    let out = tokio::task::spawn_blocking(move || {
        scarlett().args(["report", "flow", "--hours", "1", "--json", "--database-url", url.as_str()]).assert().success()
    }).await.unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(v["merged"], 1);
    assert_eq!(v["velocity"]["feature"], 1);
    assert_eq!(v["flow_time_p50_s"], 540.0);
}
```

- [ ] **Step 2: Run the tests and see them fail**

Run: `cargo nextest run -p scarlett-cli`
Expected: build error, `unresolved import scarlett_cli`.

- [ ] **Step 3: Implement the CLI.**

`lib.rs` holds the clap derive structs and `pub async fn run(cli: Cli) -> std::process::ExitCode`; `main.rs` only parses and calls it under `#[tokio::main]`. `report flow` builds `Window { since: now − hours, until: now }`, calls `Log::flow_input` then `compute_flow`, and prints `render_flow`. `render_flow(_, true)` is `serde_json::to_string_pretty`. A `LogError::Unavailable` prints its one-line message to stderr and exits 3.

- [ ] **Step 4: Run the tests, review the snapshot, run them again**

Run: `cargo nextest run -p scarlett-cli`
Expected: `spec_010_text_report_snapshot` fails with a new snapshot written to `scarlett/cli/tests/snapshots/spec_cli__spec_010_text_report_snapshot.snap.new`.

Compare that file with the layout block above. If it matches, rename it to drop `.new`. Then:

Run: `cargo nextest run -p scarlett-cli`
Expected: 9 tests pass.

- [ ] **Step 5: Add the "Rust workspace" section to `README.md`**

It states: the four crates and what each owns; how to start Postgres and set `DATABASE_URL`; the four commands with one example each; the test commands `cargo nextest run --workspace` and `cargo nextest run --workspace --profile spec`; and the no-shell rule with a pointer to the roadmap file.

- [ ] **Step 6: Run the whole gate**

Run: `cargo nextest run --workspace && cargo nextest run --workspace --profile spec && cargo clippy --workspace --all-targets -- -D warnings && cargo fmt --check && cargo deny check bans`
Expected: 45 tests pass in the first run (9 types, 12 config, 15 log, 9 cli); the `spec` profile runs the same 45; Clippy and fmt are silent; `bans ok`.

- [ ] **Step 7: Run mutation testing on the pure code**

Run: `cargo install --locked cargo-mutants && cargo mutants -p scarlett-types -p scarlett-config --test-tool nextest`
Then: `cargo mutants -p scarlett-log --file scarlett-core/log/src/flow.rs --test-tool nextest`
Expected: no `MISSED` mutants. For each one reported, add a `spec_NNN_` test that kills it and rerun. Record any mutant that cannot be killed, with the reason, in the commit message.

- [ ] **Step 8: Try it by hand against the real database**

Run: `cargo run -p scarlett-cli -- db migrate && cargo run -p scarlett-cli -- report flow --hours 24`
Expected: the layout above with `merged 0` and `n/a` values, exit code 0.

- [ ] **Step 9: Commit**

```bash
git add scarlett/cli README.md Cargo.lock
git commit -m "Add scarlett CLI: config check, schema, db migrate, flow report"
```

---

## What this plan leaves for later plans

| Phase 1 item in the spec | Where it lands |
|---|---|
| Scheduler that replaces the Mastra dispatcher and feeder | Plan 5 |
| First generator on `rig-core` with typed tools | Plan 3 |
| Merger port | Plan 6 |
| Pull requests and mid-tier review through `octocrab` | Plans 4 and 5 |
| Restartable stations | Plan 5 (built on the idempotent `append` from Task 4) |
| Cutover and deletion of the TypeScript | Plan 7 |
| Protected core in its own repository | Design Phase 2 |
| Fuzzing, Miri, Kani on Scarlett itself | Not needed yet: this plan has no `unsafe` and no hand-written parser. Revisit when the sandbox crate lands. |
