use scarlett_flow::engine::{ErrorKind, Event, Out, Record, Rules, RulesVersion, apply, start};
use scarlett_flow::graph::Graph;
use scarlett_flow::{check, replay};
use serde_json::{Value, json};

type TestResult<T> = Result<T, String>;

const FIXTURES: [(&str, &str); 4] = [
    ("edge_map", include_str!("fixtures/old_engine/edge_map.json")),
    ("edge_when", include_str!("fixtures/old_engine/edge_when.json")),
    ("node_if", include_str!("fixtures/old_engine/node_if.json")),
    ("node_config", include_str!("fixtures/old_engine/node_config.json")),
];

struct Recorded {
    graph: scarlett_flow::CheckedGraph,
    log: Vec<Record>,
    raw: Vec<Value>,
}

fn recorded(text: &str) -> TestResult<Recorded> {
    let document: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let graph: Graph = serde_json::from_value(document["graph"].clone())
        .map_err(|error| error.to_string())?;
    let graph = check(graph).map_err(|issues| format!("{issues:?}"))?;
    let raw = document["log"]
        .as_array()
        .ok_or_else(|| "log missing".to_owned())?
        .clone();
    let log = raw
        .iter()
        .map(|record| serde_json::from_value(record.clone()).map_err(|error| error.to_string()))
        .collect::<TestResult<Vec<Record>>>()?;
    Ok(Recorded { graph, log, raw })
}

#[test]
fn logs_recorded_without_a_rules_field_replay_under_the_original_rules() -> TestResult<()> {
    for (name, text) in FIXTURES {
        let run = recorded(text)?;
        assert!(
            matches!(run.log.first(), Some(Record::Host(Event::Started { .. }))),
            "{name}: first record is not an original start"
        );
        let reencoded: Vec<Value> = run
            .log
            .iter()
            .map(|record| serde_json::to_value(record).map_err(|error| error.to_string()))
            .collect::<TestResult<_>>()?;
        assert_eq!(reencoded, run.raw, "{name}: encoding is not canonical");
        let state = replay(run.graph, &run.log).map_err(|error| format!("{name}: {error:?}"))?;
        assert_eq!(state.rules(), Rules::ORIGINAL, "{name}");
        assert!(state.errors().is_empty(), "{name}");
        assert_eq!(state.record_count(), run.log.len(), "{name}");
    }
    Ok(())
}

fn started(rules: u32) -> TestResult<Event> {
    serde_json::from_value(json!({"StartedUnder": {
        "rules": rules, "context": {}, "entry": null, "execution": 0, "max_executions": 32
    }}))
    .map_err(|error| error.to_string())
}

#[test]
fn a_start_naming_a_newer_rules_version_is_refused_with_a_typed_error() -> TestResult<()> {
    let run = recorded(FIXTURES[0].1)?;
    let newer = RulesVersion::NEWEST.0 + 1;
    let (state, out) = apply(start(run.graph), started(newer)?, Out::default());
    assert_eq!(state.errors(), &[ErrorKind::UnsupportedRules]);
    assert!(state.finished());
    assert!(out.commands.is_empty());
    assert!(
        out.records
            .contains(&Record::Error(ErrorKind::UnsupportedRules))
    );
    Ok(())
}

#[test]
fn a_start_naming_the_newest_known_version_is_accepted_and_round_trips() -> TestResult<()> {
    let run = recorded(FIXTURES[0].1)?;
    let event = started(RulesVersion::NEWEST.0)?;
    let encoded = serde_json::to_value(&event).map_err(|error| error.to_string())?;
    assert_eq!(encoded["StartedUnder"]["rules"], json!(RulesVersion::NEWEST.0));
    let (state, _) = apply(start(run.graph), event, Out::default());
    assert!(state.errors().is_empty());
    assert_eq!(state.rules().version(), RulesVersion::NEWEST);
    Ok(())
}

#[test]
fn a_start_with_version_zero_is_refused() -> TestResult<()> {
    let run = recorded(FIXTURES[0].1)?;
    let (state, _) = apply(start(run.graph), started(0)?, Out::default());
    assert_eq!(state.errors(), &[ErrorKind::UnsupportedRules]);
    Ok(())
}

#[test]
fn a_snapshot_keeps_the_rules_the_run_began_with() -> TestResult<()> {
    let run = recorded(FIXTURES[0].1)?;
    let state = replay(run.graph.clone(), &run.log).map_err(|error| format!("{error:?}"))?;
    let bytes = state.snapshot().map_err(|error| format!("{error:?}"))?;
    let restored = scarlett_flow::State::restore(run.graph, &bytes)
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(restored.rules(), state.rules());
    Ok(())
}
