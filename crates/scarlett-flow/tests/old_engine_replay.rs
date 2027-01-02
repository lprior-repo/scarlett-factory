use scarlett_flow::engine::{Record, Rules, State};
use scarlett_flow::graph::Graph;
use scarlett_flow::{check, replay};
use serde_json::{Value, json};

type TestResult<T> = Result<T, String>;

const RUNS: [(&str, &str); 6] = [
    ("serial", include_str!("fixtures/old_engine/serial.json")),
    ("fan", include_str!("fixtures/old_engine/fan.json")),
    ("splice", include_str!("fixtures/old_engine/splice.json")),
    ("loop", include_str!("fixtures/old_engine/loop.json")),
    ("retry", include_str!("fixtures/old_engine/retry.json")),
    (
        "null_chain",
        include_str!("fixtures/old_engine/null_chain.json"),
    ),
];

fn unhex(text: &str) -> TestResult<Vec<u8>> {
    (0..text.len())
        .step_by(2)
        .map(|at| {
            text.get(at..at + 2)
                .ok_or_else(|| "odd hex".to_owned())
                .and_then(|pair| u8::from_str_radix(pair, 16).map_err(|error| error.to_string()))
        })
        .collect()
}

fn summary(state: &State) -> Value {
    let graph = state.live().graph();
    let results: Vec<Value> = (0..graph.nodes.len())
        .map(|index| {
            let id = scarlett_flow::graph::NodeId::new(u32::try_from(index).unwrap_or(0));
            let result = state.result(id);
            json!({
                "node": graph.nodes[index].name,
                "status": result.map(|item| format!("{:?}", item.status)),
                "output": result.map(|item| item.output.as_ref().clone()),
                "attempts": result.map(|item| item.attempts),
            })
        })
        .collect();
    json!({
        "run": format!("{:?}", state.status()),
        "finished": state.finished(),
        "errors": state.errors().iter().map(|kind| format!("{kind:?}")).collect::<Vec<_>>(),
        "records": state.record_count(),
        "results": results,
    })
}

fn load(text: &str) -> TestResult<(scarlett_flow::CheckedGraph, Vec<Record>, Value, Vec<u8>)> {
    let document: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let graph: Graph =
        serde_json::from_value(document["graph"].clone()).map_err(|error| error.to_string())?;
    let graph = check(graph).map_err(|issues| format!("{issues:?}"))?;
    let log = serde_json::from_value(document["log"].clone()).map_err(|error| error.to_string())?;
    let snapshot = unhex(document["snapshot"].as_str().ok_or("snapshot missing")?)?;
    Ok((graph, log, document["summary"].clone(), snapshot))
}

#[test]
fn runs_recorded_by_the_engine_before_rules_versions_replay_to_the_same_state() -> TestResult<()> {
    for (name, text) in RUNS {
        let (graph, log, recorded, _) = load(text)?;
        let state = replay(graph, &log).map_err(|error| format!("{name}: {error:?}"))?;
        assert_eq!(state.rules(), Rules::ORIGINAL, "{name}");
        assert_eq!(summary(&state), recorded, "{name}");
    }
    Ok(())
}

#[test]
fn snapshots_written_by_the_engine_before_rules_versions_restore_to_the_replayed_state()
-> TestResult<()> {
    for (name, text) in RUNS {
        let (graph, log, recorded, snapshot) = load(text)?;
        let restored = State::restore(graph.clone(), &snapshot)
            .map_err(|error| format!("{name}: {error:?}"))?;
        assert_eq!(restored.rules(), Rules::ORIGINAL, "{name}");
        assert_eq!(summary(&restored), recorded, "{name}");
        let replayed = replay(graph, &log).map_err(|error| format!("{name}: {error:?}"))?;
        let again = replayed
            .snapshot()
            .map_err(|error| format!("{name}: {error:?}"))?;
        assert_eq!(
            restored
                .snapshot()
                .map_err(|error| format!("{name}: {error:?}"))?,
            again,
            "{name}"
        );
        assert_eq!(
            snapshot.get(..40),
            again.get(..40),
            "{name}: header and graph digest"
        );
    }
    Ok(())
}

#[test]
fn the_recorded_logs_are_original_starts_that_re_encode_unchanged() -> TestResult<()> {
    for (name, text) in RUNS {
        let document: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
        let (_, log, _, _) = load(text)?;
        let encoded = serde_json::to_value(&log).map_err(|error| error.to_string())?;
        assert_eq!(encoded, document["log"], "{name}");
        assert!(
            matches!(
                log.first(),
                Some(Record::Host(scarlett_flow::engine::Event::Started { .. }))
            ),
            "{name}"
        );
    }
    Ok(())
}
