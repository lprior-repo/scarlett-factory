use scarlett_flow::{yaml, yaml_guard};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn rejected(source: &str) -> yaml_guard::Error {
    match yaml::load(source) {
        Err(error) => error,
        Ok(_) => panic!("unexpectedly admitted workflow: {source}"),
    }
}

#[test]
fn model_session_accepts_boolean_or_null_and_rejects_other_settings() -> TestResult {
    for (setting, expected) in [("true", json!(true)), ("false", json!(false)), ("null", json!(null))] {
        let source = format!("nodes: {{writer: {{step: model, config: {{prompt: hi, session: {setting}}}}}}}");
        let graph = yaml::load(&source)?;
        assert_eq!(graph.graph().nodes[0].config["session"], expected);
    }
    let absent = yaml::load("nodes: {writer: {step: model, config: {prompt: hi}}}")?;
    assert!(absent.graph().nodes[0].config.get("session").is_none());
    assert!(yaml::load("nodes: {writer: {step: model, config: {prompt: hi, session: enabled}}}").is_err());
    assert!(yaml::load("nodes: {writer: {step: model, config: {prompt: hi, unrelated: true}}}").is_err());
    Ok(())
}

#[test]
fn top_level_context_defaults_are_loaded() -> TestResult {
    let checked = yaml::load(
        r#"params:
  retries: 3
  mode: default
env:
  REGION: default
  TOKEN: "**redacted**"
nodes:
  only: {step: noop}
"#,
    )?;
    let graph = checked.graph();
    assert_eq!(graph.params["retries"], 3);
    assert_eq!(graph.params["mode"], "default");
    assert_eq!(graph.env["REGION"], "default");
    assert_eq!(graph.env["TOKEN"], "**redacted**");
    Ok(())
}

#[test]
fn non_mapping_context_defaults_report_their_yaml_location() {
    let params = rejected("params: []\nnodes: {only: {step: noop}}\n");
    assert!(params.message.contains("params must be a mapping"));
    assert_eq!((params.line, params.column), (1, 9));

    let env = rejected("env: nope\nnodes: {only: {step: noop}}\n");
    assert!(env.message.contains("env must be a mapping"));
    assert_eq!((env.line, env.column), (1, 6));
}

#[test]
fn context_defaults_affect_the_graph_digest() -> TestResult {
    let baseline = yaml::load("nodes: {only: {step: noop}}\n")?;
    let params = yaml::load(
        "params: {mode: changed}\nnodes: {only: {step: noop}}\n",
    )?;
    let env = yaml::load(
        "env: {REGION: changed}\nnodes: {only: {step: noop}}\n",
    )?;
    assert_ne!(baseline.digest(), params.digest());
    assert_ne!(baseline.digest(), env.digest());
    assert_ne!(params.digest(), env.digest());
    Ok(())
}

#[test]
fn caller_context_overrides_graph_defaults() -> TestResult {
    let checked = yaml::load(
        r#"params:
  retries: 3
  mode: default
env:
  REGION: default
  TOKEN: "**redacted**"
nodes:
  only: {step: noop}
"#,
    )?;
    let merged = checked.graph().merge_context(&json!({
        "params": {"mode": "caller", "extra": true},
        "env": {"REGION": "caller"},
        "other": 42
    }));
    assert_eq!(
        merged,
        json!({
            "params": {"retries": 3, "mode": "caller", "extra": true},
            "env": {"REGION": "caller", "TOKEN": "**redacted**"},
            "other": 42
        })
    );
    Ok(())
}

#[test]
fn yaml_cycles_require_an_explicit_budget() {
    let source = r#"nodes:
  start: {step: noop, next: loop}
  loop:
    step: noop
    join: any
    next: {to: loop, back: true}
"#;
    let error = rejected(source);
    assert!(error.message.contains("LoopBudget"), "{error}");

    let checked = yaml::load(&source.replace(
        "    join: any\n",
        "    join: any\n    budget: {max_firings: 2}\n",
    ))
    .expect("explicit loop budget should be accepted");
    assert!(checked.graph().nodes[1].budget_explicit);
}
