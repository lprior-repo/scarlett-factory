use crate::expr;
use crate::graph::{Fanout, Join, Node, Permission, Retry};
use crate::ids::{NodeId, ScopeId};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::rc::Rc;

pub(super) fn parse(
    name: &str,
    fields: &Map<String, Value>,
    ids: &BTreeMap<String, NodeId>,
    scopes: &BTreeMap<String, ScopeId>,
) -> Result<Node, String> {
    let mut node = Node::new(name);
    parse_action(fields, &mut node)?;
    for (key, value) in fields {
        match key.as_str() {
            "run" | "step" | "config" | "next" | "select" | "parallel" | "tiers"
            | "fallthrough" => {}
            "join" => node.join = parse_join(value)?,
            "if" => {
                node.condition = Some(match value {
                    Value::Bool(flag) => flag.to_string(),
                    _ => text(value, "if")?.to_owned(),
                });
            }
            "scope" => {
                let scope = text(value, "scope")?;
                node.scope = *scopes
                    .get(scope)
                    .ok_or_else(|| format!("unknown scope: {scope}"))?;
            }
            "budget" => {
                node.budget_explicit = true;
                parse_budget(value, &mut node)?;
            }
            "retry" => node.retry = parse_retry(value)?,
            "run_on_cancel" => node.run_on_cancel = boolean(value, key)?,
            "tolerates_failure" => node.tolerates_failure = boolean(value, key)?,
            "cancel_group" => node.cancel_group = Some(text(value, key)?.to_owned()),
            "fresh_workspace" => {
                boolean(value, key)?;
            }
            "splice" => {
                node.splice = match value.as_str() {
                    Some("deny") => Permission::Deny,
                    Some("append") => Permission::Append,
                    Some("replace_own") => Permission::ReplaceOwn,
                    Some("replace_pending") => Permission::ReplacePending,
                    _ => return Err("invalid splice permission".to_owned()),
                };
            }
            "for_each" => node.fanout = Some(parse_fanout(value, ids)?),
            _ => return Err(format!("unknown node key: {key}")),
        }
    }
    Ok(node)
}

fn parse_action(fields: &Map<String, Value>, node: &mut Node) -> Result<(), String> {
    let config = fields.get("config");
    if let Some(run) = fields.get("run") {
        if fields.contains_key("step") || config.is_some() {
            return Err("run cannot be combined with step or config".to_owned());
        }
        node.kind = "process".to_owned();
        let settings = match run {
            Value::String(command) if !command.trim().is_empty() => {
                Value::Object(Map::from_iter([("command".to_owned(), run.to_owned())]))
            }
            Value::Object(settings) => {
                validate_settings("process", settings)?;
                run.to_owned()
            }
            _ => return Err("run must be a nonblank command or process settings".to_owned()),
        };
        *Rc::make_mut(&mut node.config) = settings;
        return Ok(());
    }
    let Some(step) = fields.get("step") else {
        if config.is_some() {
            return Err("config requires step".to_owned());
        }
        return Ok(());
    };
    let kind = text(step, "step")?;
    if kind == "noop" {
        match config {
            None => return Ok(()),
            Some(Value::Object(_) | Value::Null) => {}
            Some(Value::String(source)) if source.trim_start().starts_with("${{") => {
                expr::parse(source).map_err(|error| format!("invalid noop config: {error}"))?;
            }
            _ => {
                return Err(
                    "noop config must be an object, null, or a wrapped expression".to_owned(),
                );
            }
        }
    } else {
        let settings = config
            .and_then(Value::as_object)
            .ok_or_else(|| format!("step {kind} requires a config object"))?;
        validate_settings(kind, settings)?;
        node.kind = kind.to_owned();
    }
    if let Some(config) = config {
        *Rc::make_mut(&mut node.config) = config.to_owned();
    }
    Ok(())
}

fn validate_settings(kind: &str, settings: &Map<String, Value>) -> Result<(), String> {
    let (required, optional): (&[&str], &[&str]) = match kind {
        "process" => (&["command"], &["shell", "cwd"]),
        "model" => (&["prompt", "input"], &["model", "system"]),
        "ask" => (&["question"], &["prompt", "label"]),
        "judge" => (&["commit"], &[]),
        "publish" => (&["branch"], &["repository", "title", "body"]),
        "workflow" => (
            &["workflow", "name", "graph_digest", "digest"],
            &["start_key"],
        ),
        _ => return Err(format!("unknown step kind: {kind}")),
    };
    if kind == "workflow" {
        if required
            .iter()
            .filter(|key| settings.contains_key(**key))
            .count()
            != 1
        {
            return Err("workflow requires exactly one child reference".to_owned());
        }
        if settings.contains_key("input") && settings.contains_key("context") {
            return Err("workflow accepts input or context, not both".to_owned());
        }
    }
    let mut found = false;
    for (key, value) in settings {
        if kind == "workflow" && matches!(key.as_str(), "context" | "input") {
            continue;
        }
        if kind == "process" && key == "args" {
            if !value
                .as_array()
                .is_some_and(|args| args.iter().all(Value::is_string))
            {
                return Err("process args must be a list of strings".to_owned());
            }
            continue;
        }
        if kind == "process" && key == "env" {
            if !value.as_object().is_some_and(|vars| {
                vars.iter().all(|(name, value)| {
                    !name.is_empty() && !name.contains(['=', '\0']) && value.is_string()
                })
            }) {
                return Err("process env must be a mapping of strings".to_owned());
            }
            continue;
        }
        let needed = required.contains(&key.as_str());
        if !needed && !optional.contains(&key.as_str()) {
            return Err(format!("unknown {kind} setting: {key}"));
        }
        let valid = match value {
            Value::String(text) => !needed || !text.trim().is_empty(),
            Value::Object(reference) if reference.len() == 1 => reference
                .get("$secret")
                .and_then(Value::as_str)
                .is_some_and(|name| !name.trim().is_empty()),
            _ => false,
        };
        if !valid {
            return Err(format!("invalid {kind} setting: {key}"));
        }
        found |= needed;
    }
    if !found {
        return Err(format!("{kind} requires {}", required.join(" or ")));
    }
    Ok(())
}

fn parse_join(value: &Value) -> Result<Join, String> {
    match value {
        Value::String(name) if name == "all" => Ok(Join::All),
        Value::String(name) if name == "any" => Ok(Join::Any),
        Value::Object(fields) if fields.len() == 1 && fields.contains_key("quorum") => Ok(
            Join::Quorum(positive_u32(&fields["quorum"], "join.quorum")?),
        ),
        _ => Err("join must be all, any, or {quorum: n}".to_owned()),
    }
}

fn parse_budget(value: &Value, node: &mut Node) -> Result<(), String> {
    for (key, value) in object(value, "budget")? {
        match key.as_str() {
            "max_firings" => node.max_firings = positive_u32(value, "budget.max_firings")?,
            "timeout" => {
                let millis = duration(value, "budget.timeout")?;
                if millis == 0 {
                    return Err("budget.timeout must be positive".to_owned());
                }
                node.timeout_ms = Some(millis);
            }
            _ => return Err(format!("unknown budget key: {key}")),
        }
    }
    Ok(())
}

fn parse_retry(value: &Value) -> Result<Retry, String> {
    let fields = object(value, "retry")?;
    if fields.contains_key("delay") && fields.contains_key("initial") {
        return Err("retry.delay and retry.initial cannot both be set".to_owned());
    }
    let mut retry = Retry::default();
    for (key, value) in fields {
        match key.as_str() {
            "attempts" => retry.attempts = positive_u32(value, "retry.attempts")?,
            "delay" => retry.initial_ms = duration(value, "retry.delay")?,
            "initial" => retry.initial_ms = duration(value, "retry.initial")?,
            "factor" => retry.factor = positive_u32(value, "retry.factor")?,
            "max" => retry.max_ms = duration(value, "retry.max")?,
            "classes" => {
                let classes = value
                    .as_array()
                    .ok_or_else(|| "retry.classes must be a list".to_owned())?;
                retry.classes = classes
                    .iter()
                    .map(|class| text(class, "retry.classes").map(str::to_owned))
                    .collect::<Result<_, _>>()?;
            }
            "accept_partial" => retry.accept_partial = boolean(value, "retry.accept_partial")?,
            "on_failure" => retry.on_failure = boolean(value, "retry.on_failure")?,
            "on_timeout" => retry.on_timeout = boolean(value, "retry.on_timeout")?,
            "jitter" => retry.jitter = boolean(value, "retry.jitter")?,
            _ => return Err(format!("unknown retry key: {key}")),
        }
    }
    if retry.max_ms < retry.initial_ms {
        if fields.contains_key("max") {
            return Err("retry.max must be at least the initial delay".to_owned());
        }
        retry.max_ms = retry.initial_ms;
    }
    Ok(retry)
}

fn parse_fanout(value: &Value, ids: &BTreeMap<String, NodeId>) -> Result<Fanout, String> {
    let fields = object(value, "for_each")?;
    let mut fanout = Fanout::default();
    for (key, value) in fields {
        match key.as_str() {
            "items" => {
                fanout.items = match value {
                    Value::Array(_) => serde_json::to_string(value).map_err(|e| e.to_string())?,
                    Value::String(source) => source.to_owned(),
                    _ => return Err("for_each.items must be a list or expression".to_owned()),
                };
            }
            "max_parallel" => fanout.max_parallel = positive_u32(value, "for_each.max_parallel")?,
            "until" => {
                let name = text(value, "for_each.until")?;
                fanout.until = Some(
                    *ids.get(name)
                        .ok_or_else(|| format!("unknown for_each.until node: {name}"))?,
                );
            }
            "fail_fast" => fanout.fail_fast = boolean(value, "for_each.fail_fast")?,
            "parallel" => {
                if !boolean(value, "for_each.parallel")? {
                    return Err("serial for_each requires lowering before node parsing".to_owned());
                }
            }
            _ => return Err(format!("unknown for_each key: {key}")),
        }
    }
    if fanout.items.trim().is_empty() {
        return Err("for_each.items is required".to_owned());
    }
    Ok(fanout)
}

fn object<'a>(value: &'a Value, field: &str) -> Result<&'a Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{field} must be an object"))
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| format!("{field} must be a nonblank string"))
}

fn boolean(value: &Value, field: &str) -> Result<bool, String> {
    value
        .as_bool()
        .ok_or_else(|| format!("{field} must be boolean"))
}

fn positive_u32(value: &Value, field: &str) -> Result<u32, String> {
    value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .filter(|number| *number > 0)
        .ok_or_else(|| format!("{field} must be a positive 32-bit integer"))
}

fn duration(value: &Value, field: &str) -> Result<u64, String> {
    const MAX_MS: u64 = 365 * 86_400_000;
    let invalid = || format!("invalid {field} duration");
    if let Some(millis) = value.as_u64() {
        return (millis <= MAX_MS).then_some(millis).ok_or_else(invalid);
    }
    let source = value.as_str().ok_or_else(invalid)?.trim();
    let (number, unit) = source.split_at(
        source
            .find(|c: char| !c.is_ascii_digit())
            .ok_or_else(invalid)?,
    );
    let multiplier = match unit {
        "ms" | "millis" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(invalid()),
    };
    number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
        .filter(|millis| *millis <= MAX_MS)
        .ok_or_else(invalid)
}
