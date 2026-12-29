use scarlett_flow::expr::{evaluate, parse};
use scarlett_flow::program::Program;
use serde_json::json;

fn compiled(source: &str) -> Program {
    let expression = parse(source).unwrap_or_else(|error| panic!("parse {source:?}: {error}"));
    Program::compile(&expression).unwrap_or_else(|error| panic!("compile {source:?}: {error}"))
}

#[test]
fn direct_evaluation_uses_each_context_independently() {
    let expression = parse(
        "node == 'alpha' && success() && input.id == token.id && kv.flag == env.mode && !scope_cancelled",
    )
    .unwrap_or_else(|error| panic!("parse expression: {error}"));
    let first = json!({
        "node": "alpha",
        "status": "success",
        "token": {"id": 7},
        "kv": {"flag": "green"},
        "env": {"mode": "green"},
        "scope_cancelled": false
    });
    let second = json!({
        "node": "beta",
        "status": "skipped",
        "input": {"id": 8},
        "kv": {"flag": "red"},
        "env": {"mode": "blue"},
        "scope_cancelled": true
    });
    assert_eq!(evaluate(&expression, &first), Ok(json!(true)));
    assert_eq!(evaluate(&expression, &second), Ok(json!(false)));
}

#[test]
fn compiled_program_does_not_leak_status_branches_or_aliases() {
    let program = compiled(
        "(node == 'run' && success() && input.id == token.id && kv.flag == env.mode && !scope_cancelled) || (node == 'skip' && skipped() && input.id == token.id && kv.flag == env.mode && scope_cancelled)",
    );
    let running = json!({
        "node": "run",
        "status": "success",
        "token": {"id": 11},
        "kv": {"flag": "green"},
        "env": {"mode": "green"},
        "scope_cancelled": false
    });
    let skipped = json!({
        "node": "skip",
        "status": "skipped",
        "input": {"id": 22},
        "kv": {"flag": "amber"},
        "env": {"mode": "amber"},
        "scope_cancelled": true
    });
    let failed = json!({
        "node": "run",
        "status": "failure",
        "token": {"id": 33},
        "kv": {"flag": "green"},
        "env": {"mode": "green"},
        "scope_cancelled": false
    });
    assert_eq!(program.evaluate(&running), Ok(json!(true)));
    assert_eq!(program.evaluate(&skipped), Ok(json!(true)));
    assert_eq!(program.evaluate(&failed), Ok(json!(false)));
}
