use super::*;

fn value_wire(value: &Value) -> Res<Value> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn outcome_status_wire(outcome: &Outcome) -> Res<Value> {
    let status = match outcome.status {
        Status::Success => Value::String("success".into()),
        Status::Skipped => Value::String("skipped".into()),
        Status::Cancelled => Value::String("cancelled".into()),
        Status::TimedOut => Value::String("timed_out".into()),
        Status::Failure => {
            serde_json::json!({"failure":{"message":outcome.message.as_deref().unwrap_or_default(),"class":outcome.class.as_deref().unwrap_or_default()}})
        }
        Status::PartialSuccess => return Err("nested partial_success outcome is invalid".into()),
    };
    Ok(status)
}

pub(super) fn outcome_wire(outcome: &Outcome) -> Res<Value> {
    let status = match outcome.status {
        Status::PartialSuccess => {
            let mut body = serde_json::Map::new();
            if let Some(original) = outcome.original.as_deref() {
                body.insert("underlying".into(), outcome_status_wire(original)?);
            }
            Value::Object(serde_json::Map::from_iter([(
                String::from("partial_success"),
                Value::Object(body),
            )]))
        }
        _ => outcome_status_wire(outcome)?,
    };
    let mut wire = serde_json::Map::new();
    wire.insert("status".into(), status);
    wire.insert("output".into(), value_wire(outcome.output.as_ref())?);
    wire.insert(
        "metrics".into(),
        serde_json::to_value(&outcome.metrics).map_err(|error| error.to_string())?,
    );
    if !outcome.kv.is_empty() {
        wire.insert(
            "context_updates".into(),
            serde_json::to_value(&outcome.kv).map_err(|error| error.to_string())?,
        );
    }
    Ok(Value::Object(wire))
}

fn event_wire(event: &Event, t: &Translator) -> Res<Value> {
    let mut out = serde_json::Map::new();
    match event {
        Event::Started {
            context,
            entry,
            execution,
            max_executions,
        }
        | Event::StartedWithCounts {
            context,
            entry,
            execution,
            max_executions,
            prior_firings: _,
        } => {
            out.insert("event".into(), Value::String("execution.started".into()));
            out.insert("context".into(), value_wire(context.as_ref())?);
            out.insert(
                "entry".into(),
                entry.map_or_else(
                    || Value::String("graph_entries".into()),
                    |id| serde_json::json!({"node": id.get()}),
                ),
            );
            out.insert("execution_index".into(), Value::from(*execution));
            out.insert("max_executions".into(), Value::from(*max_executions));
            let prior_firings = match event {
                Event::StartedWithCounts { prior_firings, .. } => prior_firings
                    .iter()
                    .map(|(id, count)| (id.get().to_string(), Value::from(*count)))
                    .collect(),
                Event::Started { .. } => serde_json::Map::new(),
                _ => unreachable!(),
            };
            out.insert("prior_firings".into(), Value::Object(prior_firings));
        }
        Event::Admitted {
            firing,
            attempt,
            decision,
        } => {
            out.insert("event".into(), Value::String("admission.decided".into()));
            out.insert(
                "decision_id".into(),
                match firing {
                    None => Value::String("execution_start".into()),
                    Some(id) => {
                        serde_json::json!({"attempt_start":{"attempt":attempt,"firing":id.get()}})
                    }
                },
            );
            match decision {
                Admission::Admit => {
                    out.insert("decision".into(), Value::String("admit".into()));
                }
                Admission::Skip(outcome) => {
                    out.insert(
                        "decision".into(),
                        serde_json::json!({"skip":{"outcome":outcome_wire(outcome)?}}),
                    );
                }
                Admission::Block(reason) => {
                    out.insert(
                        "decision".into(),
                        serde_json::json!({"block":{"reason":reason}}),
                    );
                }
            }
            out.insert("trace".into(), Value::Array(Vec::new()));
        }
        Event::StepStarted { firing, attempt } => {
            out.insert("event".into(), Value::String("step.started".into()));
            out.insert("firing".into(), Value::from(firing.get()));
            out.insert("attempt".into(), Value::from(*attempt));
        }
        Event::Progress {
            firing,
            attempt,
            value,
        } => {
            out.insert(
                "event".into(),
                Value::String("step.progress.recorded".into()),
            );
            out.insert("firing".into(), Value::from(firing.get()));
            out.insert("ev".into(), value_wire(value)?);
            if *attempt != 0 {
                out.insert("attempt".into(), Value::from(*attempt));
            }
        }
        Event::Finished {
            firing,
            attempt,
            outcome,
        } => {
            out.insert("event".into(), Value::String("step.finished".into()));
            out.insert("firing".into(), Value::from(firing.get()));
            out.insert("attempt".into(), Value::from(*attempt));
            out.insert("outcome".into(), outcome_wire(outcome)?);
        }
        Event::Routed {
            firing,
            attempt,
            choices,
        } => {
            out.insert("event".into(), Value::String("routing.resolved".into()));
            let mut groups = Vec::with_capacity(choices.len());
            for choice in choices {
                let decision = if choice.blocked {
                    match &choice.reason {
                        Some(reason) => serde_json::json!({"block":{"reason": reason}}),
                        None => return Err("blocked route missing reason".into()),
                    }
                } else {
                    match choice.edge {
                        Some(edge) => serde_json::json!({"emit": t.wire(edge)?}),
                        None => {
                            if choice.reason.is_some() {
                                return Err("unemitted route has reason".into());
                            }
                            serde_json::json!("none")
                        }
                    }
                };
                let trace = if choice.blocked || choice.edge.is_none() {
                    serde_json::json!([])
                } else {
                    routed_trace(choice.reason.as_deref())?
                };
                let draw = choice
                    .draw
                    .map(|roll| serde_json::json!({"roll": roll}))
                    .unwrap_or(Value::Null);
                groups.push(serde_json::json!({"group":choice.group,"decision":decision,"draw":draw,"trace":trace}));
            }
            out.insert(
                "decision_id".into(),
                serde_json::json!({"route":{"attempt":attempt,"firing":firing.get()}}),
            );
            out.insert("groups".into(), Value::Array(groups));
        }
        Event::Elapsed { firing, attempt } => {
            out.insert("event".into(), Value::String("retry.elapsed".into()));
            out.insert("firing".into(), Value::from(firing.get()));
            out.insert(
                "next_attempt".into(),
                Value::from(
                    attempt
                        .checked_add(1)
                        .ok_or_else(|| "retry elapsed attempt overflow".to_string())?,
                ),
            );
        }
        Event::Cancel(target) => {
            out.insert("event".into(), Value::String("cancel.requested".into()));
            let scope = match target {
                Target::Root => 0,
                Target::Group(group) => group
                    .parse::<u32>()
                    .map_err(|_| "cancel group must be numeric")?,
                Target::Fan(_) => return Err("fan cancel target is unsupported".into()),
            };
            match target {
                Target::Root => {
                    out.insert("target".into(), serde_json::json!({"scope":0}));
                }
                Target::Group(_) => {
                    out.insert("target".into(), serde_json::json!({"group":scope}));
                }
                Target::Fan(_) => unreachable!(),
            };
        }
        Event::Kill(target) => {
            out.insert("event".into(), Value::String("kill.requested".into()));
            let scope = match target {
                Target::Root => 0,
                Target::Group(group) => group
                    .parse::<u32>()
                    .map_err(|_| "kill group must be numeric")?,
                Target::Fan(_) => return Err("fan kill target is unsupported".into()),
            };
            out.insert("scope".into(), Value::from(scope));
        }
        Event::Deliver { firing, value } => {
            out.insert("event".into(), Value::String("control.requested".into()));
            out.insert("firing".into(), Value::from(firing.get()));
            out.insert("ctl".into(), serde_json::json!({"deliver": value}));
        }
        Event::Acquired(scope) => {
            out.insert("event".into(), Value::String("scope.acquired".into()));
            out.insert("scope".into(), Value::from(scope.get()));
        }
        Event::ScopeFailed(scope) => {
            out.insert("event".into(), Value::String("scope.failed".into()));
            out.insert("scope".into(), Value::from(scope.get()));
        }
        Event::RejectedPayload | Event::StartedUnder { .. } => {
            return Err("unsupported event encoding".into());
        }
    }
    let _ = t;
    Ok(Value::Object(out))
}

fn routed_trace(reason: Option<&str>) -> Res<Value> {
    let Some(reason) = reason else {
        return Ok(Value::Array(Vec::new()));
    };
    let trace: Value =
        serde_json::from_str(reason).map_err(|_| "invalid route trace JSON".to_string())?;
    let entries = trace
        .as_array()
        .ok_or_else(|| "route trace must be an array".to_string())?;
    for entry in entries {
        let object = entry
            .as_object()
            .ok_or_else(|| "route trace entry must be an object".to_string())?;
        if object.len() != 1 || !object.contains_key("override") {
            return Err("route trace entry has unexpected fields".into());
        }
        let override_value = object
            .get("override")
            .and_then(Value::as_object)
            .ok_or_else(|| "route trace override must be an object".to_string())?;
        if override_value.len() != 2
            || !override_value.contains_key("middleware")
            || !override_value.contains_key("edge")
        {
            return Err("route trace override has unexpected fields".into());
        }
        if override_value
            .get("middleware")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err("route trace middleware must be non-empty".into());
        }
        let edge = override_value
            .get("edge")
            .and_then(Value::as_u64)
            .ok_or_else(|| "route trace edge must be unsigned".to_string())?;
        u32::try_from(edge).map_err(|_| "route trace edge overflow".to_string())?;
    }
    Ok(trace)
}
fn first_difference(actual: &Value, expected: &Value, path: &str) -> String {
    if actual == expected {
        return path.to_owned();
    }
    match (actual, expected) {
        (Value::Object(a), Value::Object(e)) => {
            for key in a.keys().chain(e.keys()) {
                if a.get(key) != e.get(key) {
                    let next = if path.is_empty() {
                        key.to_string()
                    } else {
                        format!("{path}.{key}")
                    };
                    return first_difference(
                        a.get(key).unwrap_or(&Value::Null),
                        e.get(key).unwrap_or(&Value::Null),
                        &next,
                    );
                }
            }
            path.to_owned()
        }
        (Value::Array(a), Value::Array(e)) => {
            let index = a
                .iter()
                .zip(e)
                .position(|(left, right)| left != right)
                .unwrap_or(a.len().min(e.len()));
            first_difference(
                a.get(index).unwrap_or(&Value::Null),
                e.get(index).unwrap_or(&Value::Null),
                &format!("{path}[{index}]"),
            )
        }
        _ => path.to_owned(),
    }
}
fn forced_entry_override(record: &Record, t: &mut Translator) -> Res<()> {
    let target = match record {
        Record::Host(Event::Started {
            entry: Some(target),
            ..
        })
        | Record::Host(Event::StartedWithCounts {
            entry: Some(target),
            ..
        }) => *target,
        _ => return Ok(()),
    };
    let first_synthetic = t
        .edges
        .iter()
        .copied()
        .max()
        .map_or(Some(0), |edge| edge.checked_add(1));
    let Some(slot) = t.virtuals.get_mut(target.as_usize()) else {
        return Ok(());
    };
    *slot = first_synthetic.ok_or_else(|| "synthetic edge identifier overflow".to_string())?;
    Ok(())
}

fn record_wire(record: &Record, t: &Translator) -> Res<(Value, &'static str)> {
    match record {
        Record::Host(event) => Ok((event_wire(event, t)?, "external")),
        Record::Emitted { to, token } => Ok((
            serde_json::json!({
                "event":"token.emitted","edge":t.token_edge(token.edge, *to, token.from)?,"from":token.from.get(),"generation":token.generation,"payload":token.payload
            }),
            "core",
        )),
        Record::Applied {
            firing,
            group,
            edge: None,
        } => Ok((
            serde_json::json!({"event":"route.applied","firing":firing.get(),"group":group,"kind":"none"}),
            "core",
        )),
        Record::Applied {
            firing,
            group,
            edge: Some(edge),
        } => Ok((
            serde_json::json!({"event":"route.applied","firing":firing.get(),"group":group,"edge":t.wire(*edge)?,"kind":"edge"}),
            "core",
        )),
        Record::Expanded {
            node,
            generation,
            copies,
            items,
        } => Ok((
            serde_json::json!({
                "event":"node.expanded","node":node.get(),"generation":generation,"copies":copies,"items":items
            }),
            "core",
        )),
        Record::FailFast(node) => Ok((
            serde_json::json!({"event":"fan.fail_fast","node":node.get()}),
            "core",
        )),
        Record::Error(kind) => Ok((
            serde_json::json!({"event":"error","kind":format!("{kind:?}")}),
            "core",
        )),
    }
}

fn enrich_host_wire(mut wire: Value, input: &Value, actual: &Event) -> Res<Value> {
    let Some(object) = wire.as_object_mut() else {
        return Ok(wire);
    };
    let Some(input_object) = input.as_object() else {
        return Ok(wire);
    };
    match actual {
        Event::Routed { choices, .. } => {
            let Some(groups) = input_object.get("groups").and_then(Value::as_array) else {
                return Ok(wire);
            };
            let Some(output_groups) = object.get_mut("groups").and_then(Value::as_array_mut) else {
                return Ok(wire);
            };
            if groups.len() != choices.len() || output_groups.len() != choices.len() {
                return Err("routing draw group count mismatch".into());
            }
            for ((source, choice), output) in groups.iter().zip(choices).zip(output_groups) {
                let Some(source_group) = source.as_object() else {
                    return Err("routing draw group must be an object".into());
                };
                let Some(draw) = source_group.get("draw") else {
                    continue;
                };
                if draw.is_null() {
                    if choice.draw.is_some() {
                        return Err("absent routing draw must not have a roll".into());
                    }
                    continue;
                }
                let draw_object = draw
                    .as_object()
                    .ok_or_else(|| "routing draw must be an object or null".to_string())?;
                if draw_object.is_empty() {
                    return Err("routing draw must contain a roll".into());
                }
                let roll = draw_object
                    .get("roll")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "draw roll must be unsigned".to_string())?;
                if choice.draw != Some(roll) {
                    return Err("routing draw roll mismatch".into());
                }
                if let Some(raw_group) = source_group.get("group") {
                    let group = raw_group
                        .as_u64()
                        .or_else(|| raw_group.as_str().and_then(|value| value.parse().ok()))
                        .ok_or_else(|| "routing draw group must be an id".to_string())?;
                    if choice.group as u64 != group {
                        return Err("routing draw group mismatch".into());
                    }
                }
                output
                    .as_object_mut()
                    .ok_or_else(|| "routing output group must be object".to_string())?
                    .insert("draw".into(), value_wire(draw)?);
            }
        }
        Event::Progress { attempt, .. } => {
            if let Some(raw_attempt) = input_object.get("attempt") {
                let value = raw_attempt
                    .as_u64()
                    .ok_or_else(|| "progress attempt must be unsigned".to_string())?;
                let value = u32::try_from(value)
                    .map_err(|_| "progress attempt is out of range".to_string())?;
                if value != 0 && value != *attempt {
                    return Err("progress attempt mismatch".into());
                }
                if value != 0 {
                    object.insert("attempt".into(), value_wire(raw_attempt)?);
                }
            }
        }
        Event::Acquired(scope) => {
            for key in ["workspace", "provider", "instance", "working_directory"] {
                let value = input_object
                    .get(key)
                    .ok_or_else(|| format!("missing acquired {key}"))?;
                if !value.is_string() {
                    return Err(format!("acquired {key} must be string"));
                }
                object.insert(key.into(), value_wire(value)?);
            }
            for key in ["image", "snapshot"] {
                if let Some(value) = input_object.get(key) {
                    object.insert(key.into(), value_wire(value)?);
                }
            }
            let duration = input_object
                .get("duration_ms")
                .ok_or_else(|| "missing acquired duration_ms".to_string())?;
            if duration.as_u64().is_none() {
                return Err("acquired duration_ms must be unsigned".into());
            }
            object.insert("duration_ms".into(), value_wire(duration)?);
            let input_scope = input_object
                .get("scope")
                .and_then(Value::as_u64)
                .ok_or_else(|| "missing acquired scope".to_string())?;
            if input_scope != scope.get() as u64 {
                return Err("acquired scope mismatch".into());
            }
        }
        Event::ScopeFailed(scope) => {
            for key in ["provider", "workspace", "error"] {
                let value = input_object
                    .get(key)
                    .ok_or_else(|| format!("missing scope.failed {key}"))?;
                if !value.is_string() {
                    return Err(format!("scope.failed {key} must be string"));
                }
                object.insert(key.into(), value_wire(value)?);
            }
            let duration = input_object
                .get("duration_ms")
                .ok_or_else(|| "missing scope.failed duration_ms".to_string())?;
            if duration.as_u64().is_none() {
                return Err("scope.failed duration_ms must be unsigned".into());
            }
            object.insert("duration_ms".into(), value_wire(duration)?);
            if let Some(causes) = input_object.get("causes") {
                let causes_array = causes
                    .as_array()
                    .ok_or_else(|| "scope.failed causes must be an array".to_string())?;
                for cause in causes_array {
                    if !cause.is_string() {
                        return Err("scope.failed cause must be a string".into());
                    }
                }
                object.insert("causes".into(), value_wire(causes)?);
            }
            let input_scope = input_object
                .get("scope")
                .and_then(Value::as_u64)
                .ok_or_else(|| "missing scope.failed scope".to_string())?;
            if input_scope != scope.get() as u64 {
                return Err("scope.failed scope mismatch".into());
            }
        }
        _ => {}
    }
    Ok(wire)
}

pub(super) fn compare(
    actual: &[Record],
    expected: &Value,
    input: &Value,
    _s: &State,
    t: &mut Translator,
    base: u64,
) -> Res<()> {
    let expected = expected
        .as_array()
        .ok_or_else(|| "records must be an array".to_string())?;
    let actual_count = actual
        .iter()
        .filter(|record| !matches!(record, Record::Error(_)))
        .count();
    let expected_count = expected.len();
    let actual = actual
        .iter()
        .filter(|record| !matches!(record, Record::Error(_)));
    let expected = expected.iter();
    if actual_count != expected_count {
        return Err(format!(
            "record count mismatch: {} != {}",
            actual_count, expected_count
        ));
    }
    for (index, (actual, expected)) in actual.zip(expected).enumerate() {
        forced_entry_override(actual, t)?;
        if t.fan && matches!(actual, Record::Expanded { .. }) {
            let inner = expected
                .get("event")
                .ok_or_else(|| format!("missing wrapped event at index {index}"))?;
            fan::expanded(actual, inner, _s, t)?;
            let origin = expected.get("origin").and_then(Value::as_str);
            let seq = expected
                .get("seq")
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("missing expanded record seq at index {index}"))?;
            if origin != Some("core")
                || seq
                    != base
                        .checked_add(index as u64)
                        .ok_or_else(|| "sequence overflow".to_string())?
            {
                return Err(format!(
                    "expanded record envelope mismatch at index {index}"
                ));
            }
            continue;
        }
        let (event, origin) = record_wire(actual, t)?;
        let event = match actual {
            Record::Host(host_event) => enrich_host_wire(event, input, host_event)?,
            _ => event,
        };
        if t.fan {
            let wire = serde_json::json!({
                "event": event,
                "origin": origin,
                "seq": base.checked_add(index as u64).ok_or_else(|| "sequence overflow".to_string())?,
            });
            if &wire != expected {
                return Err(format!(
                    "record mismatch at index {index}, field {}",
                    first_difference(&wire, expected, "")
                ));
            }
        } else {
            if matches!(actual, Record::Expanded { .. }) {
                fan::expanded(actual, expected, _s, t)?;
                continue;
            }
            if &event != expected {
                return Err(format!(
                    "record mismatch at index {index}, field {}",
                    first_difference(&event, expected, "")
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_wire_preserves_nested_details() {
        let mut outcome = Outcome::new(Status::Failure, serde_json::json!({"answer": 7}));
        outcome.class = Some("exit_status:75".into());
        outcome.message = Some("worker failed".into());
        outcome.metrics.insert("tokens".into(), Value::from(12));
        outcome.kv.insert("attempt".into(), Value::from(2));
        let actual = outcome_wire(&outcome).expect("failure wire");
        let expected = serde_json::json!({
            "status": {"failure": {"message": "worker failed", "class": "exit_status:75"}},
            "output": {"answer": 7},
            "metrics": {"tokens": 12},
            "context_updates": {"attempt": 2}
        });
        assert_eq!(actual, expected);
    }

    #[test]
    fn started_with_counts_and_empty_route_have_wire_shapes() {
        let mut prior = BTreeMap::new();
        prior.insert(NodeId::new(4), 2);
        let started = event_wire(
            &Event::StartedWithCounts {
                context: serde_json::json!({"seed": true}),
                entry: Some(NodeId::new(1)),
                execution: 3,
                max_executions: 8,
                prior_firings: prior,
            },
            &Translator {
                edges: Vec::new(),
                virtuals: vec![u32::MAX; 2],
                fan: false,
                exprs: Vec::new(),
            },
        )
        .expect("started wire");
        assert_eq!(started["prior_firings"]["4"], Value::from(2));
        let applied = record_wire(
            &Record::Applied {
                firing: FiringId::new(9),
                group: 0,
                edge: None,
            },
            &Translator {
                edges: Vec::new(),
                virtuals: Vec::new(),
                fan: false,
                exprs: Vec::new(),
            },
        )
        .expect("empty route wire")
        .0;
        assert_eq!(
            applied,
            serde_json::json!({"event":"route.applied","firing":9,"group":0,"kind":"none"})
        );
    }

    #[test]
    fn partial_success_wire_preserves_underlying_and_details() {
        let mut underlying = Outcome::new(Status::Failure, Value::Null);
        underlying.class = Some("provider".into());
        underlying.message = Some("provider failed".into());
        let mut outcome = Outcome::new(Status::PartialSuccess, serde_json::json!({"kept": true}));
        outcome.original = Some(Box::new(underlying));
        outcome.metrics.insert("tokens".into(), Value::from(31));
        outcome
            .kv
            .insert("source".into(), Value::String("cache".into()));
        let actual = outcome_wire(&outcome).expect("partial success wire");
        let expected = serde_json::json!({
            "status": {"partial_success": {"underlying": {"failure": {"message": "provider failed", "class": "provider"}}}},
            "output": {"kept": true},
            "metrics": {"tokens": 31},
            "context_updates": {"source": "cache"}
        });
        assert_eq!(actual, expected);
    }
    #[test]
    fn routed_override_trace_roundtrips_in_order_and_rejects_malformed_json() {
        let translator = Translator {
            edges: vec![17],
            virtuals: Vec::new(),
            fan: false,
            exprs: Vec::new(),
        };
        let reason = serde_json::json!([
            {"override": {"middleware": "first", "edge": 17}},
            {"override": {"middleware": "second", "edge": 23}}
        ])
        .to_string();
        let event = Event::Routed {
            firing: FiringId::new(4),
            attempt: 2,
            choices: vec![Choice {
                group: 3,
                edge: Some(EdgeId::new(0)),
                draw: Some(9),
                reason: Some(reason),
                blocked: false,
            }],
        };
        let wire = event_wire(&event, &translator).expect("route wire");
        assert_eq!(
            wire["groups"][0]["trace"][0]["override"]["middleware"],
            "first"
        );
        assert_eq!(
            wire["groups"][0]["trace"][1]["override"]["middleware"],
            "second"
        );
        assert_eq!(
            crate::host::event(&wire, &translator).expect("route roundtrip"),
            event
        );

        let malformed = serde_json::json!([{"override": {"middleware": "", "edge": 17}}]);
        assert!(routed_trace(Some(&malformed.to_string())).is_err());
    }
}
