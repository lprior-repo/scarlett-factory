use super::*;

fn string(value: &Value, name: &str) -> Res<String> {
    value
        .get(name)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing string field {name}"))
}
fn owned(value: &Value) -> Res<Value> {
    serde_json::from_str(&value.to_string()).map_err(|error| error.to_string())
}
fn number(value: &Value, name: &str) -> Res<u64> {
    value
        .get(name)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing integer field {name}"))
}
fn firing(value: &Value) -> Res<FiringId> {
    u32::try_from(
        value
            .as_u64()
            .ok_or_else(|| "firing must be an integer".to_owned())?,
    )
    .map(FiringId::new)
    .map_err(|_| "firing is out of range".to_owned())
}
fn attempt(value: &Value) -> Res<u32> {
    u32::try_from(number(value, "attempt")?).map_err(|_| "attempt is out of range".to_owned())
}
fn prior_firings(value: &Value) -> Res<Option<BTreeMap<NodeId, u32>>> {
    let Some(object) = value.as_object() else {
        return Err("prior_firings must be an object".to_owned());
    };
    if object.is_empty() {
        return Ok(None);
    }
    let mut counts = BTreeMap::new();
    for (raw_id, raw_count) in object {
        let id = raw_id
            .parse::<u32>()
            .map_err(|_| "prior_firings id is invalid".to_owned())?;
        if id.to_string() != *raw_id {
            return Err("prior_firings id is not canonical".to_owned());
        }
        let count = u32::try_from(
            raw_count
                .as_u64()
                .ok_or_else(|| "prior_firings count must be a nonnegative integer".to_owned())?,
        )
        .map_err(|_| "prior_firings count is out of range".to_owned())?;
        if counts.insert(NodeId::new(id), count).is_some() {
            return Err("prior_firings contains duplicate ids".to_owned());
        }
    }
    Ok(Some(counts))
}
fn prior_attempt(value: &Value) -> Res<u32> {
    u32::try_from(number(value, "next_attempt")?)
        .map_err(|_| "next attempt is out of range".to_owned())?
        .checked_sub(1)
        .ok_or_else(|| "next attempt must be greater than zero".to_owned())
}
fn target(value: &Value) -> Res<Target> {
    let object = value
        .as_object()
        .ok_or_else(|| "target must be an object".to_owned())?;
    if object.len() != 1 {
        return Err("target must contain exactly one field".to_owned());
    }
    if let Some(scope) = object.get("scope") {
        let scope = scope
            .as_u64()
            .ok_or_else(|| "target scope must be an integer".to_owned())?;
        if scope == 0 {
            return Ok(Target::Root);
        }
        return Ok(Target::Group(scope.to_string()));
    }
    let group = object
        .get("group")
        .and_then(Value::as_u64)
        .ok_or_else(|| "target group must be an integer".to_owned())?;
    Ok(Target::Group(group.to_string()))
}
fn kill_target(value: &Value) -> Res<Target> {
    if string(value, "event")? != "kill.requested" {
        return Err("invalid kill request event".to_owned());
    }
    let scope = value
        .get("scope")
        .and_then(Value::as_u64)
        .ok_or_else(|| "kill request scope must be an integer".to_owned())?;
    if scope == 0 {
        return Ok(Target::Root);
    }
    Ok(Target::Group(scope.to_string()))
}
fn scope_event(value: &Value, failed: bool) -> Res<Event> {
    let scope = u32::try_from(
        value
            .get("scope")
            .and_then(Value::as_u64)
            .ok_or_else(|| "scope must be an unsigned integer".to_owned())?,
    )
    .map_err(|_| "scope is out of range".to_owned())?;
    string(value, "workspace")?;
    number(value, "duration_ms")?;
    if failed {
        string(value, "provider")?;
        string(value, "error")?;
        if let Some(causes) = value.get("causes") {
            causes
                .as_array()
                .ok_or_else(|| "causes must be an array".to_owned())?
                .iter()
                .try_for_each(|cause| {
                    cause
                        .as_str()
                        .ok_or_else(|| "cause must be a string".to_owned())
                        .map(|_| ())
                })?;
        }
        Ok(Event::ScopeFailed(ScopeId::new(scope)))
    } else {
        string(value, "provider")?;
        string(value, "instance")?;
        string(value, "working_directory")?;
        Ok(Event::Acquired(ScopeId::new(scope)))
    }
}
fn progress(value: &Value) -> Res<Event> {
    let firing = firing(
        value
            .get("firing")
            .ok_or_else(|| "missing firing".to_owned())?,
    )?;
    let attempt = value.get("attempt").map_or(Ok(0), |v| {
        u32::try_from(
            v.as_u64()
                .ok_or_else(|| "attempt must be an unsigned integer".to_owned())?,
        )
        .map_err(|_| "attempt is out of range".to_owned())
    })?;
    Ok(Event::Progress {
        firing,
        attempt,
        value: owned(
            value
                .get("ev")
                .ok_or_else(|| "missing progress value".to_owned())?,
        )?,
    })
}
fn control(value: &Value) -> Res<Event> {
    let ctl = value
        .get("ctl")
        .and_then(Value::as_object)
        .ok_or_else(|| "control must contain ctl object".to_owned())?;
    if ctl.len() != 1 || !ctl.contains_key("deliver") {
        return Err("unsupported control request".to_owned());
    }
    Ok(Event::Deliver {
        firing: firing(
            value
                .get("firing")
                .ok_or_else(|| "missing firing".to_owned())?,
        )?,
        value: owned(
            ctl.get("deliver")
                .ok_or_else(|| "missing delivered value".to_owned())?,
        )?,
    })
}
fn weighted_draw(value: Option<&Value>) -> Res<Option<u64>> {
    let Some(draw) = value else {
        return Ok(None);
    };
    if draw.is_null() {
        return Ok(None);
    }
    let object = draw
        .as_object()
        .ok_or_else(|| "draw must be an object".to_owned())?;
    if object.len() != 4 {
        return Err("draw must contain tier, candidates, roll, total".to_owned());
    }
    number(draw, "tier")?;
    number(draw, "total")?;
    let roll = number(draw, "roll")?;
    let candidates = draw
        .get("candidates")
        .and_then(Value::as_array)
        .ok_or_else(|| "draw candidates must be an array".to_owned())?;
    for candidate in candidates {
        candidate
            .as_u64()
            .ok_or_else(|| "draw candidate must be an unsigned integer".to_owned())?;
    }
    Ok(Some(roll))
}
fn decision_firing(value: &Value) -> Res<(Option<FiringId>, u32)> {
    if value == "execution_start" {
        return Ok((None, 0));
    }
    let object = value
        .as_object()
        .ok_or_else(|| "decision id must be execution_start or an object".to_owned())?;
    let attempt_start = object.get("attempt_start");
    let route = object.get("route");
    if attempt_start.is_some() == route.is_some() {
        return Err("decision id must contain exactly one of attempt_start or route".to_owned());
    }
    let request = attempt_start.ok_or_else(|| "admission requires attempt_start".to_owned())?;
    Ok((
        Some(firing(
            request
                .get("firing")
                .ok_or_else(|| "missing firing".to_owned())?,
        )?),
        u32::try_from(
            request
                .get("attempt")
                .and_then(Value::as_u64)
                .ok_or_else(|| "missing attempt".to_owned())?,
        )
        .map_err(|_| "attempt is out of range".to_owned())?,
    ))
}
fn route_firing(value: &Value) -> Res<(FiringId, u32)> {
    let object = value
        .as_object()
        .ok_or_else(|| "route decision id must be an object".to_owned())?;
    let route = object.get("route");
    if route.is_none() || object.contains_key("attempt_start") {
        return Err("route decision id must contain route only".to_owned());
    }
    let request = route.ok_or_else(|| "unknown route decision id".to_owned())?;
    Ok((
        firing(
            request
                .get("firing")
                .ok_or_else(|| "missing firing".to_owned())?,
        )?,
        u32::try_from(
            request
                .get("attempt")
                .and_then(Value::as_u64)
                .ok_or_else(|| "missing attempt".to_owned())?,
        )
        .map_err(|_| "attempt is out of range".to_owned())?,
    ))
}
fn plain_status(value: &str) -> Res<Status> {
    match value {
        "success" | "Success" => Ok(Status::Success),
        "timed_out" | "TimedOut" => Ok(Status::TimedOut),
        "skipped" | "Skipped" => Ok(Status::Skipped),
        "cancelled" | "canceled" | "Cancelled" | "Canceled" => Ok(Status::Cancelled),
        _ => Err("unknown outcome status".to_owned()),
    }
}
fn tagged_status(
    value: &Value,
) -> Res<(Status, Option<String>, Option<String>, Option<Box<Outcome>>)> {
    if let Some(name) = value.as_str() {
        return Ok((plain_status(name)?, None, None, None));
    }
    let object = value
        .as_object()
        .ok_or_else(|| "outcome status must be a string or tagged object".to_owned())?;
    if object.len() != 1 {
        return Err("outcome status tag must contain one field".to_owned());
    }
    if let Some(info) = object.get("failure") {
        let info = info
            .as_object()
            .ok_or_else(|| "failure status must be an object".to_owned())?;
        let message = info
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let class = info
            .get("class")
            .and_then(Value::as_str)
            .ok_or_else(|| "failure class must be a string".to_owned())?
            .to_owned();
        return Ok((Status::Failure, Some(class), message, None));
    }
    if let Some(info) = object.get("partial_success") {
        let info = info
            .as_object()
            .ok_or_else(|| "partial_success status must be an object".to_owned())?;
        let underlying = info
            .get("underlying")
            .ok_or_else(|| "partial_success requires underlying".to_owned())?;
        let original = if underlying.as_str() == Some("timed_out") {
            Outcome::new(Status::TimedOut, Value::Null)
        } else {
            let (status, class, message, nested) = tagged_status(underlying)?;
            Outcome {
                status,
                output: std::rc::Rc::new(Value::Null),
                class,
                kv: BTreeMap::new(),
                message,
                metrics: serde_json::Map::new(),
                original: nested,
            }
        };
        return Ok((Status::PartialSuccess, None, None, Some(Box::new(original))));
    }
    Err("unknown outcome status tag".to_owned())
}
pub(super) fn outcome(value: &Value) -> Res<Outcome> {
    let object = value
        .as_object()
        .ok_or_else(|| "outcome must be an object".to_owned())?;
    let (status, class, tagged_message, tagged_original) = tagged_status(
        object
            .get("status")
            .ok_or_else(|| "missing outcome status".to_owned())?,
    )?;
    let mut result = Outcome::new(
        status,
        object.get("output").map_or(Ok(Value::Null), owned)?,
    );
    result.class = class;
    result.message = tagged_message;
    result.original = tagged_original;
    if let Some(message) = object.get("message") {
        result.message = Some(
            message
                .as_str()
                .ok_or_else(|| "outcome message must be a string".to_owned())?
                .to_owned(),
        );
    }
    if let Some(metrics) = object.get("metrics") {
        result.metrics = serde_json::to_value(
            metrics
                .as_object()
                .ok_or_else(|| "outcome metrics must be an object".to_owned())?,
        )
        .map_err(|error| error.to_string())?
        .as_object()
        .ok_or_else(|| "outcome metrics must be an object".to_owned())?
        .into_iter()
        .map(|(key, value)| Ok((key.to_owned(), owned(value)?)))
        .collect::<Res<serde_json::Map<_, _>>>()?;
    }
    let context_updates = object.get("context_updates");
    let kv = object.get("kv");
    if context_updates.is_some() && kv.is_some() && context_updates != kv {
        return Err("context_updates and kv conflict".to_owned());
    }
    if let Some(updates) = context_updates.or(kv) {
        result.kv = updates
            .as_object()
            .ok_or_else(|| "context_updates must be an object".to_owned())?
            .iter()
            .map(|(key, value)| Ok((key.to_owned(), owned(value)?)))
            .collect::<Res<BTreeMap<_, _>>>()?;
    }
    if let Some(original) = object.get("original") {
        if !original.is_null() {
            let explicit = outcome(original)?;
            if let Some(tagged) = result.original.as_deref() {
                if tagged != &explicit {
                    return Err("original conflicts with partial_success underlying".to_owned());
                }
            } else {
                result.original = Some(Box::new(explicit));
            }
        }
    }
    Ok(result)
}
fn empty_trace(value: &Value) -> Res<()> {
    if let Some(trace) = value.get("trace") {
        if !trace.as_array().is_some_and(Vec::is_empty) {
            return Err("nonempty trace is unsupported".to_owned());
        }
    }
    Ok(())
}
fn emit_trace(value: &Value) -> Res<Option<String>> {
    let Some(trace) = value.get("trace") else {
        return Ok(None);
    };
    let entries = trace
        .as_array()
        .ok_or_else(|| "route trace must be an array".to_owned())?;
    if entries.is_empty() {
        return Ok(None);
    }
    for entry in entries {
        let object = entry
            .as_object()
            .ok_or_else(|| "route trace entry must be an object".to_owned())?;
        if object.len() != 1 {
            return Err("route trace entry must contain one field".to_owned());
        }
        let info = object
            .get("override")
            .and_then(Value::as_object)
            .ok_or_else(|| "route trace override must be an object".to_owned())?;
        if info.len() != 2 {
            return Err("route trace override must contain middleware and edge".to_owned());
        }
        if info
            .get("middleware")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        {
            return Err("route trace middleware must be a nonempty string".to_owned());
        }
        if info.get("edge").and_then(Value::as_u64).is_none() {
            return Err("route trace edge must be an unsigned integer".to_owned());
        }
    }
    serde_json::to_string(trace)
        .map(Some)
        .map_err(|_| "route trace serialization failed".to_owned())
}
fn entry(value: &Value, t: &Translator) -> Res<Option<NodeId>> {
    let Some(entry) = value.get("entry") else {
        return Ok(None);
    };
    if entry.is_null() {
        return Ok(None);
    }
    if let Some(object) = entry.as_object() {
        if object.len() != 1 {
            return Err("entry object must contain one field".to_owned());
        }
        let node = object
            .get("node")
            .and_then(Value::as_u64)
            .ok_or_else(|| "entry node must be an integer".to_owned())?;
        return Ok(Some(NodeId::new(
            u32::try_from(node).map_err(|_| "entry node is out of range".to_owned())?,
        )));
    }
    let name = entry
        .as_str()
        .ok_or_else(|| "entry must be a string, object, or null".to_owned())?;
    if name == "graph_entries" {
        return Ok(None);
    }
    let wire = name
        .parse::<u32>()
        .map_err(|_| format!("unknown entry {name}"))?;
    t.virtuals
        .iter()
        .position(|candidate| *candidate != u32::MAX && *candidate == wire)
        .map(|index| Ok(Some(NodeId::new(index as u32))))
        .unwrap_or_else(|| Err(format!("unknown entry {wire}")))
}
fn admission(value: &Value, t: &Translator) -> Res<Event> {
    empty_trace(value)?;
    let (firing, attempt) = decision_firing(
        value
            .get("decision_id")
            .ok_or_else(|| "missing admission decision id".to_owned())?,
    )?;
    let decision_value = value
        .get("decision")
        .ok_or_else(|| "missing admission decision".to_owned())?;
    let decision = if let Some(name) = decision_value.as_str() {
        match name {
            "admit" => Admission::Admit,
            "skip" => Admission::Skip(outcome(
                value
                    .get("outcome")
                    .ok_or_else(|| "missing skipped outcome".to_owned())?,
            )?),
            _ => return Err("unknown admission decision".to_owned()),
        }
    } else {
        let object = decision_value
            .as_object()
            .ok_or_else(|| "admission decision must be a string or object".to_owned())?;
        if object.len() != 1 {
            return Err("admission decision object must contain one field".to_owned());
        }
        if let Some(skipped) = object.get("skip") {
            let skipped_outcome = if let Some(object) = skipped.as_object() {
                if object.contains_key("outcome") {
                    if object.len() != 1 {
                        return Err("skipped admission must contain only outcome".to_owned());
                    }
                    object
                        .get("outcome")
                        .ok_or_else(|| "skipped admission requires an outcome".to_owned())?
                } else {
                    skipped
                }
            } else {
                skipped
            };
            return Ok(Event::Admitted {
                firing,
                attempt,
                decision: Admission::Skip(outcome(skipped_outcome)?),
            });
        }
        let block = object
            .get("block")
            .ok_or_else(|| "unknown admission decision object".to_owned())?
            .as_object()
            .ok_or_else(|| "blocked admission must be an object".to_owned())?;
        if block.len() != 1 {
            return Err("blocked admission must contain one field".to_owned());
        }
        let reason = block
            .get("reason")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| "blocked admission requires a reason".to_owned())?;
        Admission::Block(reason.to_owned())
    };
    let _ = t;
    Ok(Event::Admitted {
        firing,
        attempt,
        decision,
    })
}
fn routing(value: &Value, t: &Translator) -> Res<Event> {
    let (firing, attempt) = route_firing(
        value
            .get("decision_id")
            .ok_or_else(|| "missing route decision id".to_owned())?,
    )?;
    let groups = value
        .get("groups")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing route groups".to_owned())?
        .iter()
        .map(|group| {
            let d = group
                .get("decision")
                .ok_or_else(|| "missing route decision".to_owned())?;
            let draw = weighted_draw(group.get("draw"))?;
            let (edge, reason, blocked) = if d.as_str() == Some("none") {
                if group
                    .get("trace")
                    .is_some_and(|trace| !trace.as_array().is_some_and(Vec::is_empty))
                {
                    return Err("nonempty trace requires an emitted route".to_owned());
                }
                (None, None, false)
            } else {
                let object = d
                    .as_object()
                    .ok_or_else(|| "route decision must be an object or none".to_owned())?;
                let emit = object.get("emit");
                let block = object.get("block");
                if emit.is_some() == block.is_some() {
                    return Err(
                        "route decision must contain exactly one of emit or block".to_owned()
                    );
                }
                let edge = emit
                    .map(|w| {
                        u32::try_from(
                            w.as_u64()
                                .ok_or_else(|| "invalid emitted edge".to_owned())?,
                        )
                        .map_err(|_| "emitted edge is out of range".to_owned())
                        .and_then(|w| t.read(w))
                    })
                    .transpose()?;
                let reason = block
                    .map(|v| {
                        let object = v
                            .as_object()
                            .ok_or_else(|| "blocked route must be an object".to_owned())?;
                        if object.len() != 1 {
                            return Err("blocked route must contain one field".to_owned());
                        }
                        object
                            .get("reason")
                            .and_then(Value::as_str)
                            .filter(|r| !r.is_empty())
                            .map(str::to_owned)
                            .ok_or_else(|| "blocked route requires a reason".to_owned())
                    })
                    .transpose()?;
                let reason = if block.is_some() {
                    if emit_trace(group)?.is_some() {
                        return Err("nonempty trace requires an emitted route".to_owned());
                    }
                    reason
                } else {
                    emit_trace(group)?
                };
                (edge, reason, block.is_some())
            };
            Ok(Choice {
                group: u32::try_from(
                    group
                        .get("group")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| "missing group".to_owned())?,
                )
                .map_err(|_| "group is out of range".to_owned())?,
                edge,
                draw,
                reason,
                blocked,
            })
        })
        .collect::<Res<Vec<_>>>()?;
    Ok(Event::Routed {
        firing,
        attempt,
        choices: groups,
    })
}
pub(super) fn event(input: &Value, t: &Translator) -> Res<Event> {
    match string(input, "event")?.as_str() {
        "execution.started" => {
            let context = std::rc::Rc::new(
                input
                    .get("context")
                    .map_or(Ok(Value::Null), owned)?,
            );
            let entry = entry(input, t)?;
            let execution = u32::try_from(number(input, "execution_index")?)
                .map_err(|_| "execution is out of range".to_owned())?;
            let max_executions = u32::try_from(number(input, "max_executions")?)
                .map_err(|_| "max executions is out of range".to_owned())?;
            match input.get("prior_firings") {
                None => Ok(Event::Started {
                    context,
                    entry,
                    execution,
                    max_executions,
                }),
                Some(value) => match prior_firings(value)? {
                    None => Ok(Event::Started {
                        context,
                        entry,
                        execution,
                        max_executions,
                    }),
                    Some(prior_firings) => Ok(Event::StartedWithCounts {
                        context,
                        entry,
                        execution,
                        max_executions,
                        prior_firings,
                    }),
                },
            }
        }
        "admission.decided" => admission(input, t),
        "step.started" => Ok(Event::StepStarted {
            firing: firing(
                input
                    .get("firing")
                    .ok_or_else(|| "missing firing".to_owned())?,
            )?,
            attempt: attempt(input)?,
        }),
        "step.progress.recorded" => progress(input),
        "control.requested" => control(input),
        "step.finished" => Ok(Event::Finished {
            firing: firing(
                input
                    .get("firing")
                    .ok_or_else(|| "missing firing".to_owned())?,
            )?,
            attempt: attempt(input)?,
            outcome: outcome(
                input
                    .get("outcome")
                    .ok_or_else(|| "missing outcome".to_owned())?,
            )?,
        }),
        "retry.elapsed" => Ok(Event::Elapsed {
            firing: firing(
                input
                    .get("firing")
                    .ok_or_else(|| "missing firing".to_owned())?,
            )?,
            attempt: prior_attempt(input)?,
        }),
        "step.delivered" => Ok(Event::Deliver {
            firing: firing(
                input
                    .get("firing")
                    .ok_or_else(|| "missing firing".to_owned())?,
            )?,
            value: owned(
                input
                    .get("value")
                    .ok_or_else(|| "missing delivered value".to_owned())?,
            )?,
        }),
        "cancel.requested" => Ok(Event::Cancel(target(
            input
                .get("target")
                .ok_or_else(|| "missing cancel target".to_owned())?,
        )?)),
        "kill.requested" => Ok(Event::Kill(kill_target(input)?)),
        "scope.acquired" => scope_event(input, false),
        "scope.failed" => scope_event(input, true),
        "routing.resolved" => routing(input, t),
        other => Err(format!("unsupported nonsplice host event {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::Event;
    use super::NodeId;
    use super::Translator;
    use super::outcome;
    use super::routing;
    use scarlett_flow::engine::Status;
    use serde_json::json;

    #[test]
    fn emitted_override_trace_becomes_reason_without_changing_edge() {
        let translator = Translator {
            edges: vec![42],
            virtuals: Vec::new(),
            fan: false,
            exprs: Vec::new(),
        };
        let event = routing(&json!({"decision_id":{"route":{"firing":0,"attempt":1}},"groups":[{"group":0,"decision":{"emit":42},"trace":[{"override":{"middleware":"probe","edge":0}}]}]}), &translator).expect("valid trace");
        let Event::Routed { choices, .. } = event else {
            panic!("expected routed event")
        };
        assert_eq!(choices[0].edge.map(|edge| edge.get()), Some(0));
        assert_eq!(
            choices[0].reason.as_deref(),
            Some(r#"[{"override":{"middleware":"probe","edge":0}}]"#)
        );
    }

    #[test]
    fn unassigned_virtual_entry_is_not_a_seed() -> Result<(), String> {
        let translator = Translator {
            edges: Vec::new(),
            virtuals: vec![u32::MAX, 7],
            fan: false,
            exprs: Vec::new(),
        };
        assert!(super::entry(&json!({"entry": "4294967295"}), &translator).is_err());
        assert_eq!(
            super::entry(&json!({"entry": "7"}), &translator)?
                .map(|node| node.get()),
            Some(1)
        );
        Ok(())
    }
    #[test]
    fn malformed_and_nonemitted_traces_are_rejected() {
        let translator = Translator {
            edges: vec![42],
            virtuals: Vec::new(),
            fan: false,
            exprs: Vec::new(),
        };
        let traces = vec![
            json!([{"override":{"middleware":"","edge":0}}]),
            json!([{"override":{"middleware":"probe","edge":-1}}]),
            json!({"override":{"middleware":"probe","edge":0}}),
        ];
        for trace in traces {
            let input = json!({"decision_id":{"route":{"firing":0,"attempt":1}},"groups":[{"group":0,"decision":{"emit":42},"trace":trace}]});
            assert!(routing(&input, &translator).is_err());
        }
        let input = json!({"decision_id":{"route":{"firing":0,"attempt":1}},"groups":[{"group":0,"decision":"none","trace":[{"override":{"middleware":"probe","edge":0}}]}]});
        assert!(routing(&input, &translator).is_err());
        let input = json!({"decision_id":{"route":{"firing":0,"attempt":1}},"groups":[{"group":0,"decision":{"block":{"reason":"paused"}},"trace":[{"override":{"middleware":"probe","edge":0}}]}]});
        assert!(routing(&input, &translator).is_err());
        let input = json!({"decision_id":{"route":{"firing":0,"attempt":1}},"groups":[{"group":0,"decision":{"block":{"reason":"paused"}},"trace":[]}]});
        assert!(routing(&input, &translator).is_ok());
    }


    #[test]
    fn routing_block_requires_nested_reason_object() {
        let translator = Translator {
            edges: Vec::new(),
            virtuals: Vec::new(),
            fan: false,
            exprs: Vec::new(),
        };
        let base = json!({"decision_id": {"route": {"firing": 0, "attempt": 1}}, "groups": [{"group": 0, "decision": {"block": {"reason": "paused"}}}]});
        assert!(routing(&base, &translator).is_ok());
        for decision in [
            json!({"block": "paused"}),
            json!({"block": {"reason": ""}}),
            json!({"block": {"reason": 1}}),
        ] {
            let input = json!({"decision_id": {"route": {"firing": 0, "attempt": 1}}, "groups": [{"group": 0, "decision": decision}]});
            assert!(routing(&input, &translator).is_err());
        }
    }

    #[test]
    fn prior_firings_parses_counts() {
        let parsed = super::prior_firings(&json!({"0": 2, "4294967295": 7}))
            .expect("valid prior firings")
            .expect("nonempty counts");
        assert_eq!(parsed.get(&NodeId::new(0)), Some(&2));
        assert_eq!(parsed.get(&NodeId::new(u32::MAX)), Some(&7));
    }

    #[test]
    fn prior_firings_rejects_malformed_values() {
        for value in [
            json!([]),
            json!({"01": 1}),
            json!({"1": 1, "01": 2}),
            json!({"-1": 1}),
            json!({"4294967296": 1}),
            json!({"1": -1}),
            json!({"1": u64::from(u32::MAX) + 1}),
            json!({"1": "1"}),
        ] {
            assert!(super::prior_firings(&value).is_err(), "accepted {value}");
        }
    }

    #[test]
    fn empty_prior_firings_preserves_started_shape() {
        assert!(
            super::prior_firings(&json!({}))
                .expect("empty prior firings")
                .is_none()
        );
    }

    #[test]
    fn tagged_failure_preserves_class_and_message() {
        let parsed = outcome(&json!({
            "status": {"failure": {"class": "exit_status:1", "message": "command failed"}},
            "output": null, "metrics": {"exit_code": 1},
            "context_updates": {"attempted": true}
        }))
        .expect("failure outcome");
        assert_eq!(parsed.status, Status::Failure);
        assert_eq!(parsed.class.as_deref(), Some("exit_status:1"));
        assert_eq!(parsed.message.as_deref(), Some("command failed"));
        assert_eq!(parsed.metrics.get("exit_code"), Some(&json!(1)));
        assert_eq!(parsed.kv.get("attempted"), Some(&json!(true)));
        assert!(parsed.original.is_none());
    }

    #[test]
    fn partial_failure_preserves_nested_message_and_class() {
        let parsed = outcome(&json!({
            "status": {"partial_success": {"underlying": {
                "failure": {"class": "exit_status:2", "message": "one shard failed"}
            }}},
            "output": {"completed": 3}, "metrics": {"duration_ms": 1200},
            "context_updates": {"shards": 4}
        }))
        .expect("partial outcome");
        assert_eq!(parsed.status, Status::PartialSuccess);
        let nested = parsed.original.as_deref().expect("nested failure");
        assert_eq!(nested.status, Status::Failure);
        assert_eq!(nested.class.as_deref(), Some("exit_status:2"));
        assert_eq!(nested.message.as_deref(), Some("one shard failed"));
        assert_eq!(parsed.metrics.get("duration_ms"), Some(&json!(1200)));
        assert_eq!(parsed.kv.get("shards"), Some(&json!(4)));
    }

    #[test]
    fn plain_success_remains_compatible() {
        let parsed = outcome(&json!({"status": "success", "output": {"ok": true}}))
            .expect("plain success outcome");
        assert_eq!(parsed.status, Status::Success);
        assert_eq!(parsed.output, json!({"ok": true}));
        assert!(parsed.class.is_none());
        assert!(parsed.message.is_none());
        assert!(parsed.original.is_none());
    }

    #[test]
    fn conflicting_context_update_aliases_are_rejected() {
        let error = outcome(
            &json!({"status": "success", "context_updates": {"attempt": 1}, "kv": {"attempt": 2}}),
        )
        .expect_err("conflicting aliases must fail closed");
        assert!(error.contains("context_updates and kv conflict"));
    }

    #[test]
    fn conflicting_partial_original_is_rejected() {
        let error = outcome(&json!({
            "status": {"partial_success": {"underlying": {"failure": {"class": "provider", "message": "tagged"}}}},
            "original": {"status": {"failure": {"class": "provider", "message": "explicit"}}}
        })).expect_err("conflicting originals must fail closed");
        assert!(error.contains("original conflicts with partial_success underlying"));
    }
}
