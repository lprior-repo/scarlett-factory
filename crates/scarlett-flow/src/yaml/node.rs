use crate::expr;
use crate::graph::{Fanout, Join, Node, Permission, Retry};
use crate::ids::{NodeId, ScopeId};
use crate::question::{QUESTION_SETTING_KEYS, QuestionSpec};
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
                    Value::Null
                    | Value::Number(_)
                    | Value::String(_)
                    | Value::Array(_)
                    | Value::Object(_) => text(value, "if")?.to_owned(),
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
            "stall_timeout" => node.stall_ms = Some(duration(value, key)?),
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
        return parse_run(fields, run, config, node);
    }
    let Some(step) = fields.get("step") else {
        if config.is_some() {
            return Err("config requires step".to_owned());
        }
        return Ok(());
    };
    parse_step(step, config, node)
}

fn parse_run(
    fields: &Map<String, Value>,
    run: &Value,
    config: Option<&Value>,
    node: &mut Node,
) -> Result<(), String> {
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
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::String(_) => {
            return Err("run must be a nonblank command or process settings".to_owned());
        }
    };
    *Rc::make_mut(&mut node.config) = settings;
    Ok(())
}

fn parse_step(step: &Value, config: Option<&Value>, node: &mut Node) -> Result<(), String> {
    let kind = text(step, "step")?;
    if kind == "noop" {
        validate_noop_config(config)?;
    } else {
        let settings = config
            .and_then(Value::as_object)
            .ok_or_else(|| format!("step {kind} requires a config object"))?;
        validate_settings(kind, settings)?;
        node.kind = kind.to_owned();
    }
    if let Some(step_config) = config {
        *Rc::make_mut(&mut node.config) = step_config.to_owned();
    }
    Ok(())
}

fn validate_noop_config(config: Option<&Value>) -> Result<(), String> {
    match config {
        None | Some(Value::Object(_) | Value::Null) => Ok(()),
        Some(Value::String(source)) if source.trim_start().starts_with("${{") => {
            expr::parse(source).map_err(|error| format!("invalid noop config: {error}"))?;
            Ok(())
        }
        Some(Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::String(_)) => {
            Err("noop config must be an object, null, or a wrapped expression".to_owned())
        }
    }
}

fn validate_settings(kind: &str, settings: &Map<String, Value>) -> Result<(), String> {
    let (required, optional): (&[&str], &[&str]) = match kind {
        "process" => (&["command"], &["shell", "cwd"]),
        "model" => (&["prompt", "input"], &["model", "system", "output_format"]),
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
        validate_workflow_settings(required, settings)?;
    }
    for (key, value) in settings {
        if validate_special_setting(kind, key, value)? {
            continue;
        }
        validate_standard_setting(kind, key, value, required, optional)?;
    }
    if kind == "ask" {
        QuestionSpec::from_settings(settings)?;
    }
    Ok(())
}

fn validate_special_setting(kind: &str, key: &str, value: &Value) -> Result<bool, String> {
    if kind == "model" && key == "session" {
        if !value.is_null() {
            boolean(value, key)?;
        }
        return Ok(true);
    }
    if kind == "model" && key == "stream" {
        boolean(value, key)?;
        return Ok(true);
    }
    if kind == "model" && key == "skills" {
        let skills = value.as_object().ok_or("skills must be an object")?;
        if skills.len() > 128 || skills.iter().any(|(name, value)| {
            name.is_empty() || name.len() > 64 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                || !value.as_str().is_some_and(|text| !text.trim().is_empty())
        }) {
            return Err("invalid skills".to_owned());
        }
        return Ok(true);
    }
    if kind == "model" && key == "output_schema" {
        return Ok(true);
    }
    if kind == "workflow" && (key == "context" || key == "input") {
        return Ok(true);
    }
    if kind == "ask" && QUESTION_SETTING_KEYS.contains(&key) {
        return Ok(true);
    }
    if kind == "process" {
        if key == "args" {
            validate_process_args(value)?;
            return Ok(true);
        }
        if key == "env" {
            validate_process_env(value)?;
            return Ok(true);
        }
    }
    Ok(false)
}

fn validate_standard_setting(
    kind: &str,
    key: &str,
    value: &Value,
    required: &[&str],
    optional: &[&str],
) -> Result<(), String> {
    let needed = required.contains(&key);
    if !needed && !optional.contains(&key) {
        return Err(format!("unknown {kind} setting: {key}"));
    }
    if !valid_setting_value(needed, value) {
        return Err(format!("invalid {kind} setting: {key}"));
    }
    Ok(())
}

fn valid_setting_value(needed: bool, value: &Value) -> bool {
    match value {
        Value::String(text) => !needed || !text.trim().is_empty(),
        Value::Object(reference) if reference.len() == 1 => reference
            .get("$secret")
            .and_then(Value::as_str)
            .is_some_and(|name| !name.trim().is_empty()),
        _ => false,
    }
}

fn validate_workflow_settings(
    required: &[&str],
    settings: &Map<String, Value>,
) -> Result<(), String> {
    let count = required
        .iter()
        .filter(|key| settings.contains_key(**key))
        .count();
    if count != 1 {
        return Err("workflow requires exactly one child reference".to_owned());
    }
    if settings.contains_key("input") && settings.contains_key("context") {
        return Err("workflow accepts input or context, not both".to_owned());
    }
    Ok(())
}

fn validate_process_args(value: &Value) -> Result<(), String> {
    let Some(args) = value.as_array() else {
        return Err("process args must be a list of strings".to_owned());
    };
    if args.iter().any(|arg| !arg.is_string()) {
        return Err("process args must be a list of strings".to_owned());
    }
    Ok(())
}

fn validate_process_env(value: &Value) -> Result<(), String> {
    let Some(vars) = value.as_object() else {
        return Err("process env must be a mapping of strings".to_owned());
    };
    for (name, entry) in vars {
        if name.is_empty() || name.contains(['=', '\0']) || !entry.is_string() {
            return Err("process env must be a mapping of strings".to_owned());
        }
    }
    Ok(())
}

fn parse_join(value: &Value) -> Result<Join, String> {
    match value {
        Value::String(name) if name == "all" => Ok(Join::All),
        Value::String(name) if name == "any" => Ok(Join::Any),
        Value::Object(fields) => {
            if fields.len() != 1 {
                return Err("join must be all, any, or {quorum: n}".to_owned());
            }
            let Some(quorum) = fields.get("quorum") else {
                return Err("join must be all, any, or {quorum: n}".to_owned());
            };
            let number = positive_u32(quorum, "join.quorum")?;
            Ok(Join::Quorum(number))
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::String(_) => {
            Err("join must be all, any, or {quorum: n}".to_owned())
        }
    }
}

fn parse_budget(value: &Value, node: &mut Node) -> Result<(), String> {
    let fields = object(value, "budget")?;
    for (key, entry) in fields {
        match key.as_str() {
            "max_firings" => node.max_firings = positive_u32(entry, "budget.max_firings")?,
            "timeout" => {
                let millis = duration(entry, "budget.timeout")?;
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

pub(super) fn parse_retry(value: &Value) -> Result<Retry, String> {
    let fields = object(value, "retry")?;
    if fields.contains_key("delay") && fields.contains_key("initial") {
        return Err("retry.delay and retry.initial cannot both be set".to_owned());
    }
    let mut retry = Retry::default();
    for (key, entry) in fields {
        match key.as_str() {
            "attempts" => retry.attempts = positive_u32(entry, "retry.attempts")?,
            "delay" => retry.initial_ms = duration(entry, "retry.delay")?,
            "initial" => retry.initial_ms = duration(entry, "retry.initial")?,
            "factor" => retry.factor = positive_u32(entry, "retry.factor")?,
            "max" => retry.max_ms = duration(entry, "retry.max")?,
            "classes" => {
                let classes = entry
                    .as_array()
                    .ok_or_else(|| "retry.classes must be a list".to_owned())?;
                for class in classes {
                    retry.classes.push(text(class, "retry.classes")?.to_owned());
                }
            }
            "accept_partial" => retry.accept_partial = boolean(entry, "retry.accept_partial")?,
            "on_failure" => retry.on_failure = boolean(entry, "retry.on_failure")?,
            "on_timeout" => retry.on_timeout = boolean(entry, "retry.on_timeout")?,
            "jitter" => retry.jitter = boolean(entry, "retry.jitter")?,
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
    for (key, entry) in fields {
        match key.as_str() {
            "items" => {
                fanout.items = match entry {
                    Value::Array(_) => serde_json::to_string(entry).map_err(|e| e.to_string())?,
                    Value::String(source) => source.to_owned(),
                    Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => {
                        return Err("for_each.items must be a list or expression".to_owned());
                    }
                };
            }
            "max_parallel" => fanout.max_parallel = positive_u32(entry, "for_each.max_parallel")?,
            "until" => {
                let name = text(entry, "for_each.until")?;
                fanout.until = Some(
                    *ids.get(name)
                        .ok_or_else(|| format!("unknown for_each.until node: {name}"))?,
                );
            }
            "fail_fast" => fanout.fail_fast = boolean(entry, "for_each.fail_fast")?,
            "parallel" => {
                if !boolean(entry, "for_each.parallel")? {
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
    let Some(fields) = value.as_object() else {
        return Err(format!("{field} must be an object"));
    };
    Ok(fields)
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, String> {
    let Some(text) = value.as_str() else {
        return Err(format!("{field} must be a nonblank string"));
    };
    if text.trim().is_empty() {
        return Err(format!("{field} must be a nonblank string"));
    }
    Ok(text)
}

fn boolean(value: &Value, field: &str) -> Result<bool, String> {
    let Some(flag) = value.as_bool() else {
        return Err(format!("{field} must be boolean"));
    };
    Ok(flag)
}

fn positive_u32(value: &Value, field: &str) -> Result<u32, String> {
    let Some(number) = value.as_u64() else {
        return Err(format!("{field} must be a positive 32-bit integer"));
    };
    let number =
        u32::try_from(number).map_err(|_| format!("{field} must be a positive 32-bit integer"))?;
    if number == 0 {
        return Err(format!("{field} must be a positive 32-bit integer"));
    }
    Ok(number)
}

pub(super) fn duration(value: &Value, field: &str) -> Result<u64, String> {
    const MAX_MS: u64 = 365 * 86_400_000;
    let invalid = || format!("invalid {field} duration");
    if let Some(millis) = value.as_u64() {
        if millis > MAX_MS {
            return Err(invalid());
        }
        return Ok(millis);
    }
    let Some(source) = value.as_str() else {
        return Err(invalid());
    };
    let source = source.trim();
    let Some(split) = source.find(|c: char| !c.is_ascii_digit()) else {
        return Err(invalid());
    };
    let (number, unit) = source.split_at(split);
    if number.is_empty() {
        return Err(invalid());
    }
    let multiplier = match unit {
        "ms" | "millis" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err(invalid()),
    };
    let Some(millis) = number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(multiplier))
    else {
        return Err(invalid());
    };
    if millis > MAX_MS {
        return Err(invalid());
    }
    Ok(millis)
}
