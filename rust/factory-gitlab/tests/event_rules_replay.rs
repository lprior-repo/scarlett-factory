//! Replays `@mastra/factory`'s `rules/event-rules.js` cases captured from the installed JS
//! (Node 20). Pure cases compare each helper's result; async cases run each storage flow against
//! a scripted stub and compare the result and every recorded storage call.

use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll, Waker};

use factory_gitlab::event_rules::{
    EventRule, EventRules, RuleSet, card_update_decision, closed_by_routes, compose_event_rule,
    is_status_event_decision, pull_request_move_by_routes, routed_only,
    unreviewed_pull_request_card, with_pull_request_trust, without_route_event,
};
use factory_gitlab::event_rules_storage::{
    CardUpdate, ObservedChange, Outcome, RouteContext, RuleCommit, RuleStorage, commit_card_update,
    commit_observed_change, route_event_decision,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/event_rules.json");
const FIXED_NOW: &str = "2026-03-01T12:00:00.000Z";
const SCOPE_ORG: &str = "org1";
const SCOPE_PROJECT: &str = "proj1";

/// A rule spec: `"absent"`, `"off"`, or `{returns: json}` (a handler answering that value).
fn to_rule(spec: &Value) -> Option<EventRule> {
    if spec == "off" {
        return Some(EventRule::Off);
    }
    let returns = spec.get("returns")?.clone();
    Some(EventRule::On(Arc::new(move |_: &Value| {
        Some(returns.clone())
    })))
}

/// The `{kind, result}` shape the capture records for a rule.
fn describe(rule: Option<&EventRule>) -> Value {
    match rule {
        None => json!({"kind": "absent", "result": null}),
        Some(EventRule::Off) => json!({"kind": "off", "result": null}),
        Some(EventRule::On(handler)) => json!({
            "kind": "handler",
            "result": handler(&json!({})).unwrap_or(Value::Null),
        }),
    }
}

fn select_case(entry: &Value) -> (Value, Value) {
    let input = &entry["input"];
    let base = to_rule(&input["base"]);
    let board_rule = to_rule(&input["board"]);
    let mut rules = EventRules::new();
    if let Some(rule) = &base {
        rules.insert("ev".into(), rule.clone());
    }
    let mut set = RuleSet::new(rules);
    if input["explicit"] == true {
        set.record_explicit_overrides(&[("ev", base.clone())]);
    }
    let mut board = EventRules::new();
    if let Some(rule) = board_rule {
        board.insert("ev".into(), rule);
    }
    let actual = describe(set.select_event_rule(&board, "ev").as_ref());
    (actual, entry["result"].clone())
}

fn pure_case(entry: &Value) -> (Value, Value) {
    let input = &entry["input"];
    let result = entry["result"].clone();
    let actual = match entry["fn"].as_str().unwrap_or("") {
        "selectEventRule" => return select_case(entry),
        "composeEventRule" => {
            describe(compose_event_rule(to_rule(&input["board"]), to_rule(&input["base"])).as_ref())
        }
        "isStatusEventDecision" => json!(is_status_event_decision(&input["decision"])),
        "unreviewedPullRequestCard" => json!(unreviewed_pull_request_card(
            input["context"].get("item"),
            input["context"].get("flow"),
        )),
        "routedOnly" => {
            let context = &input["context"];
            let terminal = context["phase"]["kind"] == "terminal";
            let ingress = context["ingress"]["id"].as_str().unwrap_or("");
            routed_only(terminal, ingress, input["event"].as_str().unwrap_or(""))
                .unwrap_or(Value::Null)
        }
        "closedByRoutes" => closed_by_routes(input["canceled"] == true, &input["move"]),
        "pullRequestMoveByRoutes" => {
            pull_request_move_by_routes(input["event"].as_str().unwrap_or(""), &input["move"])
        }
        "withPullRequestTrust" => with_pull_request_trust(
            input["entry"].clone(),
            input["trusted"] == true,
            input["actorTrusted"] == true,
        ),
        "withoutRouteEvent" => without_route_event(input["entry"].clone()),
        "cardUpdateDecision" => card_update_decision(
            input["ingressId"].as_str().unwrap_or(""),
            input["event"].clone(),
            input["fromCardSession"] == true,
        ),
        other => json!({"unknown fn": other}),
    };
    (actual, result)
}

#[test]
fn pure_helpers_match_captured_js() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap_or(Value::Null);
    let cases = fixture["pure"].as_array().cloned().unwrap_or_default();
    assert!(!cases.is_empty(), "fixture has no pure cases");
    for entry in &cases {
        let (actual, expected) = pure_case(entry);
        assert_eq!(actual, expected, "pure case {entry}");
    }
}

/// One scripted storage operation; the recorded calls share the call log.
struct Stub {
    script: Mutex<Value>,
    calls: Mutex<Vec<Value>>,
}

#[derive(Debug)]
enum StubError {
    Conflict,
    Other(String),
}

impl std::fmt::Display for StubError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Conflict => write!(f, "revision conflict"),
            Self::Other(message) => write!(f, "{message}"),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Stub {
    fn new(script: &Value) -> Self {
        Self {
            script: Mutex::new(script.clone()),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn record(&self, method: &str, args: Value) {
        lock(&self.calls).push(json!({"method": method, "args": args}));
    }

    /// The next scripted step for a method, or `None` once its queue is empty.
    fn take(&self, method: &str) -> Option<Value> {
        let mut script = lock(&self.script);
        let queue = script.get_mut(method)?.as_array_mut()?;
        (!queue.is_empty()).then(|| queue.remove(0))
    }

    fn unscripted(method: &str) -> StubError {
        StubError::Other(format!("unscripted {method}"))
    }
}

impl RuleStorage for Stub {
    type Error = StubError;

    async fn commit_rule_evaluation(&self, request: Value) -> Result<RuleCommit, StubError> {
        self.record("commitRuleEvaluation", json!([request]));
        let step = self
            .take("commitRuleEvaluation")
            .ok_or_else(|| Self::unscripted("commitRuleEvaluation"))?;
        Ok(match step["return"]["status"].as_str().unwrap_or("") {
            "committed" => RuleCommit::Committed,
            "replayed" => RuleCommit::Replayed,
            "missing" => RuleCommit::Missing,
            _ => RuleCommit::Retry,
        })
    }

    async fn sync_card(&self, request: Value) -> Result<(), StubError> {
        self.record("syncCard", json!([request]));
        let step = self
            .take("syncCard")
            .ok_or_else(|| Self::unscripted("syncCard"))?;
        match step["throw"].as_str() {
            Some("conflict") => Err(StubError::Conflict),
            Some(_) => Err(StubError::Other("boom".into())),
            None => Ok(()),
        }
    }

    async fn get(&self, org_id: &str, id: &str) -> Result<Option<Value>, StubError> {
        self.record("get", json!([{"orgId": org_id, "id": id}]));
        let step = self.take("get").ok_or_else(|| Self::unscripted("get"))?;
        Ok(Some(step["return"].clone()).filter(|value| !value.is_null()))
    }

    async fn list_deferred_decisions(
        &self,
        org_id: &str,
        factory_project_id: &str,
        filter: Value,
    ) -> Result<Vec<Value>, StubError> {
        self.record(
            "listDeferredDecisions",
            json!([org_id, factory_project_id, filter]),
        );
        let step = self
            .take("listDeferredDecisions")
            .ok_or_else(|| Self::unscripted("listDeferredDecisions"))?;
        Ok(step["return"].as_array().cloned().unwrap_or_default())
    }

    fn is_revision_conflict(&self, error: &StubError) -> bool {
        matches!(error, StubError::Conflict)
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
            return value;
        }
    }
}

fn str_of<'v>(value: &'v Value, key: &str) -> &'v str {
    value[key].as_str().unwrap_or("")
}

fn outcome_json(result: Result<Outcome, StubError>) -> Value {
    match result {
        Ok(outcome) => json!(outcome.as_str()),
        Err(error) => json!({"error": error.to_string()}),
    }
}

fn run_route(stub: &Stub, input: &Value) -> Result<Option<Value>, StubError> {
    let context = &input["context"];
    let route = RouteContext {
        item: context.get("item"),
        board_event: context.get("boardEvent"),
        ingress_id: str_of(&context["ingress"], "id"),
        terminal: context["phase"]["kind"] == "terminal",
    };
    block_on(route_event_decision(stub, &route, SCOPE_ORG, SCOPE_PROJECT))
}

fn run_card(stub: &Stub, entry: &Value) -> Result<Outcome, StubError> {
    let input = &entry["input"]["input"];
    let update = CardUpdate {
        org_id: str_of(input, "orgId"),
        factory_project_id: str_of(input, "factoryProjectId"),
        item: &input["item"],
        ingress: &input["ingress"],
        event: input.get("event").cloned(),
        from_card_session: input["fromCardSession"] == true,
        actor: &input["actor"],
        now: entry["input"]["now"].as_str().map(str::to_owned),
    };
    block_on(commit_card_update(stub, update, FIXED_NOW))
}

fn run_observed(stub: &Stub, entry: &Value) -> Result<Outcome, StubError> {
    let input = &entry["input"]["input"];
    let change = ObservedChange {
        org_id: str_of(input, "orgId"),
        factory_project_id: str_of(input, "factoryProjectId"),
        item: &input["item"],
        ingress_id: str_of(input, "ingressId"),
        labels: input["labels"]
            .as_array()
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        assignee: input["assignee"].as_str().map(str::to_owned),
        metadata: input["metadata"].clone(),
        observed_at: str_of(input, "observedAt").to_owned(),
        actor: &input["actor"],
        clock: FIXED_NOW,
    };
    block_on(commit_observed_change(stub, change))
}

/// Runs one captured async case and returns its result and recorded calls.
fn run_async_case(entry: &Value) -> (Value, Value) {
    let stub = Stub::new(&entry["script"]);
    let result = match entry["fn"].as_str().unwrap_or("") {
        "routeEventDecision" => match run_route(&stub, &entry["input"]) {
            Ok(decision) => decision.unwrap_or(Value::Null),
            Err(error) => json!({"error": error.to_string()}),
        },
        "commitCardUpdate" => outcome_json(run_card(&stub, entry)),
        "commitObservedChange" => outcome_json(run_observed(&stub, entry)),
        other => json!({"unknown fn": other}),
    };
    (result, Value::Array(lock(&stub.calls).clone()))
}

#[test]
fn async_flows_match_captured_js() {
    let fixture: Value = serde_json::from_str(FIXTURE).unwrap_or(Value::Null);
    let cases = fixture["async"].as_array().cloned().unwrap_or_default();
    assert!(!cases.is_empty(), "fixture has no async cases");
    for entry in &cases {
        let (result, calls) = run_async_case(entry);
        let name = str_of(entry, "name");
        assert_eq!(result, entry["result"], "result of {name}");
        assert_eq!(calls, entry["calls"], "storage calls of {name}");
    }
}
