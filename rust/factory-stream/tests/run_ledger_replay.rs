//! Replays `run-ledger.jsonl`: the call sequence, results and warning counts
//! of `session/run-audit.js` driven through its exported functions against a
//! fake open-run ledger (captured by `/tmp/stream-capture/ledger.mjs`, method
//! in rust/MAP.md). The scenario bodies are shared with the Postgres run
//! (`run_scenarios` in `scenarios.rs`), so the same calls are checked here
//! against the in-memory double.

mod common;
#[path = "run_ledger_replay/ledger_double.rs"]
mod ledger_double;
#[path = "run_ledger_replay/scenarios.rs"]
mod scenarios;

use common::{TestResult, ensure_eq, load_fixture};
use ledger_double::Handle;
use scenarios::Harness;
use scenarios::{run_scenario, scenario_thread};

#[test]
fn replays_every_captured_scenario() -> TestResult {
    let records = load_fixture("run-ledger.jsonl")?;
    ensure_eq("scenario count", &records.len(), &16)?;
    for record in &records {
        let name = record["scenario"].as_str().ok_or("scenario name")?;
        let handle = Handle::fresh(scenario_thread(name));
        let actual = run_scenario(name, &handle)?;
        ensure_eq(&format!("{name} calls"), &actual.calls, &record["calls"])?;
        ensure_eq(
            &format!("{name} results"),
            &actual.results,
            &record["results"],
        )?;
        let expected_warnings = record["warnings"].as_u64().ok_or("warnings count")?;
        ensure_eq(
            &format!("{name} warnings"),
            &(actual.warnings as u64),
            &expected_warnings,
        )?;
    }
    Ok(())
}
