use super::*;

fn decision_id(value: Option<FiringId>, attempt: u32) -> Value {
    match value {
        None => Value::String("execution_start".to_owned()),
        Some(value) => {
            serde_json::json!({"attempt_start":{"attempt":attempt,"firing":value.get()}})
        }
    }
}

fn token(token: &Token, target: NodeId, t: &Translator) -> Res<Value> {
    Ok(
        serde_json::json!({"edge":t.token_edge(token.edge,target,token.from)?,"from":token.from.get(),"generation":token.generation,"payload":token.payload}),
    )
}

fn rule(rule: Rule) -> &'static str {
    match rule {
        Rule::First => "First",
        Rule::HighestWeight => "HighestWeight",
        Rule::LowestRank => "LowestRank",
        Rule::WeightedRandom => "WeightedRandom",
    }
}

fn tier_wire(rule: Rule, tier: Option<u32>) -> Option<u32> {
    if rule == Rule::First && tier == Some(0) {
        None
    } else {
        tier
    }
}

fn restart_edge(commands: &[Command], target: NodeId) -> Option<(FiringId, EdgeId)> {
    commands.iter().rev().find_map(|command| match command {
        Command::Resolve { firing, groups, .. } => groups.iter().find_map(|group| {
            group
                .candidates
                .iter()
                .find(|candidate| candidate.restart && candidate.target == target)
                .map(|candidate| (*firing, candidate.edge))
        }),
        _ => None,
    })
}

fn command(
    command: &Command,
    state: &State,
    t: &Translator,
    records: &[Record],
    prior_commands: &[Command],
) -> Res<Value> {
    Ok(match command {
        Command::Admit { firing, attempt } => {
            serde_json::json!({"Admit":{"decision_id":decision_id(*firing,*attempt)}})
        }
        Command::Acquire(scope) => serde_json::json!({"AcquireScope":{"scope":scope.get()}}),
        Command::Release(scope) => serde_json::json!({"ReleaseScope":{"scope":scope.get()}}),
        Command::Start {
            firing,
            node,
            attempt,
            generation,
            scope,
            inputs,
            config,
        } => {
            let inputs = inputs
                .iter()
                .map(|x| token(x, *node, t))
                .collect::<Res<Vec<_>>>()?;
            serde_json::json!({"StartStep":{"attempt":attempt,"config":config,"generation":generation,"id":firing.get(),"inputs":inputs,"node":node.get(),"scope":scope.get()}})
        }
        Command::Resolve {
            firing,
            attempt,
            groups,
            restart_allowed,
        } => {
            let groups=groups.iter().map(|g| {
                let candidates=g.candidates.iter().map(|c| Ok(serde_json::json!({"edge":t.wire(c.edge)?,"rank":c.rank,"target":state.live().graph().nodes.get(c.target.as_usize()).ok_or_else(|| format!("missing target node {}", c.target.get()))?.name,"transition":if c.restart {"Restart"} else {"Continue"},"weight":c.weight}))).collect::<Res<Vec<_>>>()?;
                Ok(serde_json::json!({"candidates":candidates,"group":g.group,"pick":rule(g.rule),"tier":tier_wire(g.rule,g.tier)}))
            }).collect::<Res<Vec<_>>>()?;
            serde_json::json!({"ResolveRouting":{"decision_id":{"route":{"attempt":attempt,"firing":firing.get()}},"groups":groups,"restart_allowed":restart_allowed}})
        }
        Command::Finish {
            status, restart, ..
        } => {
            let status = match status {
                RunStatus::Success => "success",
                RunStatus::Failed => "failed",
                RunStatus::Cancelled => "cancelled",
            };
            let exit = match restart {
                None => serde_json::json!({"terminal":{"status":status}}),
                Some(target) => {
                    let applied = restart_edge(prior_commands, *target).ok_or_else(|| {
                        format!("missing restart decision edge to {}", target.get())
                    })?;
                    serde_json::json!({"restart":{"edge":t.wire(applied.1)?,"target":target.get(),"source":applied.0.get()}})
                }
            };
            serde_json::json!({"FinishExecution":{"exit":exit}})
        }
        Command::Control { firing, control } => {
            let ctl = match control {
                Control::Cancel => serde_json::json!("cancel"),
                Control::Kill => serde_json::json!("kill"),
                Control::Deliver(value) => serde_json::json!({"deliver":value}),
            };
            serde_json::json!({"DeliverControl":{"firing":firing.get(),"ctl":ctl}})
        }
        Command::Retry {
            firing,
            attempt,
            delay_ms,
        } => {
            let next_attempt = attempt
                .checked_add(1)
                .ok_or_else(|| "retry attempt overflow".to_owned())?;
            let secs = delay_ms / 1000;
            let millis = delay_ms % 1000;
            let nanos = millis * 1_000_000;
            serde_json::json!({"ScheduleRetry":{"firing":firing.get(),"next_attempt":next_attempt,"base_delay":{"secs":secs,"nanos":nanos}}})
        }
    })
}

const MAX_DIAGNOSTIC_DEPTH: usize = 16;
const MAX_DIAGNOSTIC_ITEMS: usize = 256;

fn first_mismatch(actual: &Value, expected: &Value, path: &str) -> Option<String> {
    fn at(actual: &Value, expected: &Value, path: &str, depth: usize) -> Option<String> {
        if actual == expected {
            return None;
        }
        if depth >= MAX_DIAGNOSTIC_DEPTH {
            return Some(path.to_owned());
        }
        match (actual, expected) {
            (Value::Object(actual), Value::Object(expected)) => {
                for key in actual.keys().take(MAX_DIAGNOSTIC_ITEMS) {
                    if !expected.contains_key(key) {
                        return Some(format!("{path}.{key}"));
                    }
                    if let Some(found) = at(
                        &actual[key],
                        &expected[key],
                        &format!("{path}.{key}"),
                        depth + 1,
                    ) {
                        return Some(found);
                    }
                }
                for key in expected.keys().take(MAX_DIAGNOSTIC_ITEMS) {
                    if !actual.contains_key(key) {
                        return Some(format!("{path}.{key}"));
                    }
                }
                Some(path.to_owned())
            }
            (Value::Array(actual), Value::Array(expected)) => {
                let common = actual.len().min(expected.len()).min(MAX_DIAGNOSTIC_ITEMS);
                for index in 0..common {
                    if let Some(found) = at(
                        &actual[index],
                        &expected[index],
                        &format!("{path}[{index}]"),
                        depth + 1,
                    ) {
                        return Some(found);
                    }
                }
                if actual.len() != expected.len() {
                    Some(format!("{path}.len"))
                } else if actual.len() > MAX_DIAGNOSTIC_ITEMS {
                    Some(format!("{path}[{MAX_DIAGNOSTIC_ITEMS}]"))
                } else {
                    Some(path.to_owned())
                }
            }
            _ => Some(path.to_owned()),
        }
    }

    at(actual, expected, path, 0)
}

pub(super) fn compare(
    actual: &[Command],
    expected: &Value,
    state: &State,
    t: &Translator,
    records: &[Record],
) -> Res<()> {
    let expected = expected
        .as_array()
        .ok_or_else(|| "commands: expected array".to_owned())?;
    if actual.len() != expected.len() {
        return Err(format!(
            "commands: count mismatch: {} != {}",
            actual.len(),
            expected.len()
        ));
    }
    for (i, (a, e)) in actual.iter().zip(expected).enumerate() {
        let got = command(a, state, t, records, &actual[..i])?;
        if let Some(path) = first_mismatch(&got, e, &format!("commands[{i}]")) {
            return Err(format!("{path}: mismatch"));
        }
    }
    Ok(())
}
