
use scarlett_flow::expr::{evaluate, parse};
use serde::Deserialize;
use serde_json::{Value, json};

const FORMAT: &str = "scarlett-recorded/1";

#[derive(Debug, Deserialize)]
struct Corpus {
    format: String,
    runs: Vec<Run>,
}

#[derive(Debug, Deserialize)]
struct Run {
    id: String,
    #[serde(default)]
    host_events: Vec<HostEvent>,
    #[serde(default)]
    expressions: Vec<NamedExpression>,
    #[serde(default)]
    validations: Vec<Validation>,
}

#[derive(Debug, Deserialize)]
struct HostEvent {
    kind: String,
    #[serde(default)]
    at_ms: u64,
    #[serde(default)]
    value: Value,
}

#[derive(Debug, Deserialize)]
struct NamedExpression {
    name: String,
    source: String,
}

#[derive(Debug, Deserialize)]
struct Validation {
    expression: String,
    expect: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Pass,
    Fail,
}

fn load_corpus(text: &str) -> Result<Corpus, String> {
    let corpus: Corpus = serde_json::from_str(text).map_err(|e| e.to_string())?;
    if corpus.format != FORMAT {
        return Err(format!("unsupported format: {}", corpus.format));
    }
    Ok(corpus)
}

fn run_context(run: &Run) -> Result<Value, String> {
    let events: Vec<Value> = run
        .host_events
        .iter()
        .map(|event| {
            json!({
                "kind": event.kind,
                "at_ms": event.at_ms,
                "value": event.value,
            })
        })
        .collect();
    let mut context = json!({ "inputs": { "events": events } });

    let mut bindings = serde_json::Map::new();
    for named in &run.expressions {
        let expr = parse(&named.source).map_err(|e| format!("{}: {}", named.name, e))?;
        let value = evaluate(&expr, &context).map_err(|e| format!("{}: {}", named.name, e))?;
        bindings.insert(named.name.clone(), value);
    }
    context["inputs"]["bindings"] = Value::Object(bindings);
    Ok(context)
}

fn run_verdict(run: &Run) -> Verdict {
    let context = match run_context(run) {
        Ok(context) => context,
        Err(_) => return Verdict::Fail,
    };
    for validation in &run.validations {
        let expr = match parse(&validation.expression) {
            Ok(expr) => expr,
            Err(_) => return Verdict::Fail,
        };
        match evaluate(&expr, &context) {
            Ok(value) if value == validation.expect => {}
            _ => return Verdict::Fail,
        }
    }
    Verdict::Pass
}

fn run_corpus(corpus: &Corpus) -> Vec<(String, Verdict)> {
    corpus.runs.iter().map(|run| (run.id.clone(), run_verdict(run))).collect()
}

fn sample_corpus() -> Corpus {
    load_corpus(include_str!("fixtures/recorded/sample.json")).expect("sample fixture loads")
}

#[test]
fn sample_fixture_all_runs_pass() {
    let corpus = sample_corpus();
    let results = run_corpus(&corpus);
    assert!(!results.is_empty(), "sample fixture must contain runs");
    assert!(
        results.iter().all(|(_, verdict)| *verdict == Verdict::Pass),
        "all sample runs must pass"
    );
}

#[test]
fn wrong_expectation_fails() {
    let corpus = load_corpus(
        r#"{
            "format": "scarlett-recorded/1",
            "runs": [
                {
                    "id": "wrong-expectation",
                    "host_events": [
                        { "kind": "timer", "at_ms": 1000, "value": { "tick": 1 } }
                    ],
                    "validations": [
                        { "expression": "inputs.events[0].at_ms", "expect": 999 }
                    ]
                }
            ]
        }"#,
    )
    .unwrap();
    assert_eq!(run_corpus(&corpus), vec![("wrong-expectation".to_owned(), Verdict::Fail)]);
}

#[test]
fn failing_expression_fails() {
    let corpus = load_corpus(
        r#"{
            "format": "scarlett-recorded/1",
            "runs": [
                {
                    "id": "div-by-zero",
                    "validations": [
                        { "expression": "1 / 0", "expect": 1 }
                    ]
                }
            ]
        }"#,
    )
    .unwrap();
    assert_eq!(run_corpus(&corpus), vec![("div-by-zero".to_owned(), Verdict::Fail)]);
}

#[test]
fn unknown_format_is_rejected() {
    let corpus = r#"{"format": "scarlett-recorded/2", "runs": []}"#;
    assert!(load_corpus(corpus).is_err());
}

#[test]
fn malformed_json_is_rejected() {
    assert!(load_corpus("{").is_err());
}
