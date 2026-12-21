use scarlett_runtime::turn::approval_park::{
    ApprovalHub, ApprovalRegistry, DEFAULT_DECLINE_REASON, Field, GateScope, Response,
};
use scarlett_runtime::turn::controller_turn::ApprovalDecision;
use scarlett_runtime::turn::suspension_mirror::{Suspension, SuspensionMirror};
use serde_json::{Map, Value, json};

const FIXTURE: &str = include_str!("fixtures/approval_classes.json");

type Scenario = fn() -> Vec<Value>;

const SCENARIOS: &[(&str, Scenario)] = &[
    ("approve_then_second_stale", approve_then_second_stale),
    ("respond_unknown_when_empty", respond_unknown_when_empty),
    (
        "respond_unknown_when_other_parked",
        respond_unknown_when_other_parked,
    ),
    ("decline_with_context", decline_with_context),
    ("duplicate_arm_shares_promise", duplicate_arm_shares_promise),
    ("always_allow_grants_thread", always_allow_grants_thread),
    ("cancel_one_thread_only", cancel_one_thread_only),
    (
        "cancel_untagged_filter_skips_tagged",
        cancel_untagged_filter_skips_tagged,
    ),
    ("detach_keeps_run_parked", detach_keeps_run_parked),
    (
        "cancel_no_filter_releases_all",
        cancel_no_filter_releases_all,
    ),
    (
        "suspension_register_and_resolve",
        suspension_register_and_resolve,
    ),
    (
        "suspension_ambiguous_partial_address",
        suspension_ambiguous_partial_address,
    ),
    (
        "suspension_other_thread_invisible",
        suspension_other_thread_invisible,
    ),
    ("suspension_delete_for_run", suspension_delete_for_run),
    (
        "suspension_reregister_keeps_binding",
        suspension_reregister_keeps_binding,
    ),
];

#[test]
fn every_class_scenario_replays_to_the_fixture() -> Result<(), String> {
    let doc: Value = serde_json::from_str(FIXTURE).map_err(|e| e.to_string())?;
    let fixture = doc["scenarios"]
        .as_object()
        .ok_or("fixture scenarios is not an object")?;
    assert_eq!(SCENARIOS.len(), 15, "scenario table size");
    assert_eq!(fixture.len(), SCENARIOS.len(), "fixture scenario count");
    for (name, scenario) in SCENARIOS {
        let want = fixture
            .get(*name)
            .ok_or_else(|| format!("fixture lacks scenario {name}"))?;
        assert_eq!(&Value::Array(scenario()), want, "scenario {name}");
    }
    Ok(())
}

#[test]
fn closed_hub_does_not_resume_a_claimed_suspension() {
    let hub = ApprovalHub::default();
    hub.with_state(|state| state.register_suspension("call-1", "thread-1", "run-1"))
        .expect("suspension registers");
    let claim = hub
        .with_state(|state| state.claim_suspension(Some("call-1"), Some("run-1")))
        .expect("suspension is claimed");
    assert_eq!(claim["accepted"], true);

    hub.close().expect("hub closes");
    let resume = hub
        .respond_to_suspension(json!("answer"), Some("call-1"), Some("run-1"))
        .expect("response call succeeds");
    assert!(resume.is_none(), "closed hub must not produce a resume");
}

fn resp<'a>(decision: &'a str, call: &'a str, thread: &'a str, run: &'a str) -> Response<'a> {
    Response {
        decision: Some(decision),
        call: Some(call),
        thread: Some(thread),
        run: Some(run),
        decline_reason: None,
    }
}

fn gate_json(call: &str, tool: &str, thread: Option<&str>, run: Option<&str>) -> Value {
    let mut m = Map::new();
    m.insert("toolCallId".into(), json!(call));
    m.insert("toolName".into(), json!(tool));
    if let Some(t) = thread {
        m.insert("threadId".into(), json!(t));
    }
    if let Some(r) = run {
        m.insert("runId".into(), json!(r));
    }
    Value::Object(m)
}

fn armed_list(reg: &ApprovalRegistry) -> Value {
    Value::Array(
        reg.parked()
            .iter()
            .map(|(c, t, th, r, _)| gate_json(c, t, th.as_deref(), r.as_deref()))
            .collect(),
    )
}

fn decision_json(d: &ApprovalDecision) -> Value {
    match d {
        ApprovalDecision::Approved => json!({ "decision": "approve" }),
        ApprovalDecision::Detached => json!({ "decision": "detached" }),
        ApprovalDecision::Denied { reason } if reason == DEFAULT_DECLINE_REASON => {
            json!({ "decision": "decline" })
        }
        ApprovalDecision::Denied { reason } => {
            json!({ "decision": "decline", "declineContext": reason })
        }
    }
}

fn waiter(
    reg: &ApprovalRegistry,
    name: &str,
    call: &str,
    thread: Option<&str>,
    run: Option<&str>,
) -> Vec<Value> {
    reg.decision_for_gate(call, thread, run)
        .map(|d| json!({ "waiter": name, "released": decision_json(d) }))
        .into_iter()
        .collect()
}

fn approve_then_second_stale() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    let mut steps =
        vec![json!({ "op": "respond", "result": reg.respond(resp("approve", "c1", "t1", "r1")) })];
    steps
        .push(json!({ "op": "respond", "result": reg.respond(resp("approve", "c1", "t1", "r1")) }));
    steps.extend(waiter(&reg, "c1", "c1", Some("t1"), Some("r1")));
    steps
}

fn respond_unknown_when_empty() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    let response = Response {
        decision: Some("approve"),
        call: Some("nope"),
        ..Response::default()
    };
    vec![json!({ "op": "respond", "result": reg.respond(response) })]
}

fn respond_unknown_when_other_parked() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    let response = Response {
        decision: Some("approve"),
        call: Some("nope"),
        ..Response::default()
    };
    vec![json!({ "op": "respond", "result": reg.respond(response) })]
}

fn decline_with_context() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    let response = Response {
        decline_reason: Some("no"),
        ..resp("decline", "c1", "t1", "r1")
    };
    let mut steps = vec![json!({ "op": "respond", "result": reg.respond(response) })];
    steps.extend(waiter(&reg, "c1", "c1", Some("t1"), Some("r1")));
    steps
}

fn duplicate_arm_shares_promise() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    let before = reg.gate_count();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    let same = reg.gate_count() == before;
    let mut steps = vec![json!({ "op": "same_promise", "same": same, "armed": armed_list(&reg) })];
    steps
        .push(json!({ "op": "respond", "result": reg.respond(resp("approve", "c1", "t1", "r1")) }));
    steps.extend(waiter(&reg, "c1", "c1", Some("t1"), Some("r1")));
    steps
}

fn always_allow_grants_thread() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    let mut steps = vec![json!({
        "op": "respond",
        "result": reg.respond(resp("always_allow_category", "c1", "t1", "r1")),
    })];
    let grants: Vec<Value> = reg
        .always_allowed()
        .iter()
        .map(|(tool, thread)| json!([tool, thread]))
        .collect();
    steps.push(json!({ "op": "grants", "grants": grants }));
    steps.extend(waiter(&reg, "c1", "c1", Some("t1"), Some("r1")));
    steps
}

fn cancel_one_thread_only() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    reg.arm_tagged("c2", "write", Some("t2"), Some("r2"), &Value::Null);
    let scope = GateScope {
        thread: Field::Is("t1"),
        run: Field::Is("r1"),
        ..GateScope::default()
    };
    let released = reg.cancel(&scope);
    let mut steps =
        vec![json!({ "op": "cancel", "released": released, "armed": armed_list(&reg) })];
    steps.extend(waiter(&reg, "c1", "c1", Some("t1"), Some("r1")));
    steps
}

fn cancel_untagged_filter_skips_tagged() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    reg.arm_tagged("c2", "write", None, None, &Value::Null);
    let scope = GateScope {
        thread: Field::Untagged,
        ..GateScope::default()
    };
    let released = reg.cancel(&scope);
    let mut steps =
        vec![json!({ "op": "cancel", "released": released, "armed": armed_list(&reg) })];
    steps.extend(waiter(&reg, "c2", "c2", None, None));
    steps
}

fn detach_keeps_run_parked() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    let scope = GateScope {
        thread: Field::Is("t1"),
        ..GateScope::default()
    };
    let released = reg.detach(&scope);
    let armed = reg.is_armed_in(&GateScope::default());
    let mut steps = vec![json!({ "op": "detach", "released": released, "armed": armed })];
    steps.extend(waiter(&reg, "c1", "c1", Some("t1"), Some("r1")));
    steps
}

fn cancel_no_filter_releases_all() -> Vec<Value> {
    let mut reg = ApprovalRegistry::default();
    reg.arm_tagged("c1", "write", Some("t1"), Some("r1"), &Value::Null);
    reg.arm_tagged("c2", "write", Some("t2"), Some("r2"), &Value::Null);
    let released = reg.cancel(&GateScope::default());
    let armed = reg.is_armed_in(&GateScope::default());
    let mut steps = vec![json!({ "op": "cancel", "released": released, "armed": armed })];
    steps.extend(waiter(&reg, "c1", "c1", Some("t1"), Some("r1")));
    steps.extend(waiter(&reg, "c2", "c2", Some("t2"), Some("r2")));
    steps
}

fn record(call: &str, run: &str, tool: &str, thread: &str) -> Suspension {
    Suspension {
        call: call.to_owned(),
        run: run.to_owned(),
        tool: tool.to_owned(),
        thread: Some(thread.to_owned()),
        resource: "res".to_owned(),
    }
}

fn address_json(s: &Suspension) -> Value {
    json!({
        "threadId": s.thread,
        "resourceId": s.resource,
        "runId": s.run,
        "toolCallId": s.call,
    })
}

fn record_json(s: &Suspension) -> Value {
    json!({
        "toolCallId": s.call,
        "runId": s.run,
        "toolName": s.tool,
        "threadId": s.thread,
        "resourceId": s.resource,
    })
}

fn bound_mirror() -> SuspensionMirror {
    let mut mirror = SuspensionMirror::default();
    mirror.bind("res", Some("t1"));
    mirror
}

fn suspension_register_and_resolve() -> Vec<Value> {
    let mut mirror = bound_mirror();
    mirror.register(record("c1", "r1", "ask_user", "t1"));
    let resolved = mirror.resolve_address(Some("c1"), None).map(address_json);
    vec![
        opt_step("resolve", resolved),
        json!({ "op": "has_pending", "value": mirror.has_pending() }),
    ]
}

fn suspension_ambiguous_partial_address() -> Vec<Value> {
    let mut mirror = bound_mirror();
    mirror.register(record("c1", "r1", "ask_user", "t1"));
    mirror.register(record("c2", "r1", "ask_user", "t1"));
    let partial = mirror.resolve_address(None, Some("r1")).map(address_json);
    let exact = mirror.resolve_address(Some("c2"), None).map(address_json);
    vec![
        opt_step("resolve_partial", partial),
        opt_step("resolve_exact", exact),
    ]
}

fn suspension_other_thread_invisible() -> Vec<Value> {
    let mut mirror = bound_mirror();
    mirror.register(record("c9", "r9", "ask_user", "t2"));
    let resolved = mirror.resolve_address(Some("c9"), None).map(address_json);
    let dropped: Vec<Value> = mirror.clear().iter().map(record_json).collect();
    let has = mirror.get(Some("t2"), "res", "r9", "c9").is_some();
    vec![
        opt_step("resolve", resolved),
        json!({ "op": "clear_active", "dropped": dropped }),
        json!({ "op": "still_parked_other_thread", "has": has }),
    ]
}

fn suspension_delete_for_run() -> Vec<Value> {
    let mut mirror = bound_mirror();
    mirror.register(record("c1", "r1", "ask_user", "t1"));
    mirror.register(record("c2", "r2", "ask_user", "t1"));
    let dropped: Vec<Value> = mirror
        .delete_for_run("r1")
        .iter()
        .map(record_json)
        .collect();
    let list: Vec<Value> = mirror
        .list_for_run("r2")
        .into_iter()
        .map(record_json)
        .collect();
    vec![
        json!({ "op": "delete_for_run", "dropped": dropped }),
        json!({ "op": "list_run_r2", "list": list }),
    ]
}

fn suspension_reregister_keeps_binding() -> Vec<Value> {
    let mut mirror = bound_mirror();
    mirror.register(record("c1", "r1", "ask_user", "t1"));
    mirror.register(record("c1", "r1", "submit_plan", "t1"));
    let got = mirror.get(Some("t1"), "res", "r1", "c1").map(record_json);
    vec![opt_step("get", got)]
}
fn opt_step(op: &str, result: Option<Value>) -> Value {
    match result {
        Some(v) => json!({ "op": op, "result": v }),
        None => json!({ "op": op }),
    }
}
