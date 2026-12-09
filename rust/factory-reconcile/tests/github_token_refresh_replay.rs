//! Replays `fixtures/github_token_refresh_capture.jsonl` (captured from the original JS under
//! Node 20) against `github_token_refresh::GithubRequestState`. Each row runs its ops in order on a
//! fresh request state and records each read; a resolver's call count is checked too.

use factory_github::session_pat_refresh::PatKind;
use factory_reconcile::github_token_refresh::{GithubRequestState, MISSING_WORKSPACE};
use serde_json::{Value, json};
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

type TestResult = Result<(), Box<dyn Error>>;
type Injector = Box<dyn Fn() -> Option<String> + Send + Sync>;

const FIXTURE: &str = include_str!("fixtures/github_token_refresh_capture.jsonl");
const TARGETS: [&str; 2] = [
    r#"{"owner":"o","repo":"r","installationId":7}"#,
    r#"{"owner":"o2","repo":"r2"}"#,
];

fn rows() -> Result<Vec<Value>, Box<dyn Error>> {
    FIXTURE
        .lines()
        .map(|line| Ok(serde_json::from_str(line)?))
        .collect()
}

/// The op argument: a missing entry or JSON `null` is `undefined`, which clears the slot.
fn arg(op: &[Value]) -> Option<&Value> {
    op.get(1).filter(|v| !v.is_null())
}

fn target_for(arg: Option<&Value>) -> Option<Value> {
    let index = arg?.as_u64()? as usize;
    serde_json::from_str(TARGETS.get(index)?).ok()
}

fn text_arg(arg: Option<&Value>) -> Option<String> {
    arg?.as_str().map(str::to_owned)
}

/// Runs one op, pushing any read onto `outputs`. A resolver counts its calls in `calls`.
fn run_op(
    state: &mut GithubRequestState<String>,
    op: &[Value],
    calls: &Arc<AtomicUsize>,
    outputs: &mut Vec<Value>,
) -> TestResult {
    let name = op.first().and_then(Value::as_str).ok_or("op name")?;
    let value = arg(op);
    match name {
        "target_set" => state.register_refresh_target(target_for(value)),
        "target_get" => outputs.push(
            state
                .refresh_target()
                .cloned()
                .unwrap_or(json!({"$undefined": true})),
        ),
        "kind_set" => state.register_pat_kind(value.and_then(Value::as_str)),
        "kind_get" => outputs.push(json!(match state.pat_kind() {
            PatKind::Reviewer => "reviewer",
            PatKind::Default => "default",
        })),
        "inj_set" => state.register_token_injector(text_arg(value).map(|t| format!("inj-{t}"))),
        "res_set" => register_resolver(state, text_arg(value), calls),
        "require" => outputs.push(require_output(state)),
        other => return Err(format!("unknown op {other}").into()),
    }
    Ok(())
}

fn register_resolver(
    state: &mut GithubRequestState<String>,
    label: Option<String>,
    calls: &Arc<AtomicUsize>,
) {
    let Some(label) = label else {
        state.register_token_injector_resolver::<Injector>(None);
        return;
    };
    let calls = Arc::clone(calls);
    state.register_token_injector_resolver(Some(move || {
        calls.fetch_add(1, Ordering::SeqCst);
        Some(format!("res-{label}"))
    }));
}

fn require_output(state: &GithubRequestState<String>) -> Value {
    match state.require_token_injector() {
        Ok(Some(token)) => json!({"ok": token}),
        Ok(None) => json!({"ok": {"$undefined": true}}),
        Err(err) => {
            assert_eq!(err.to_string(), MISSING_WORKSPACE);
            json!({"err": err.to_string()})
        }
    }
}

#[test]
fn github_token_refresh_matches_original() -> TestResult {
    for row in rows()? {
        let mut state = GithubRequestState::<String>::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut outputs = Vec::new();
        for op in row["ops"].as_array().ok_or("ops array")? {
            run_op(
                &mut state,
                op.as_array().ok_or("op array")?,
                &calls,
                &mut outputs,
            )?;
        }
        assert_eq!(json!(outputs), row["outputs"], "outputs for {}", row["ops"]);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            row["resolver_calls"].as_u64().ok_or("count")? as usize
        );
    }
    Ok(())
}
