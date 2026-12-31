use crate::expr;
use crate::limits::MAX_GRAPH_NODES;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Fields = Map<String, Value>;

struct Plan {
    seed: String,
    head: String,
    body: String,
    incoming: bool,
}

pub(super) fn lower(nodes: &mut Fields) -> Result<BTreeMap<String, String>, String> {
    let mut plans = BTreeMap::new();
    let mut ordinal = 0;
    for (name, node) in nodes.iter() {
        if node
            .get("for_each")
            .and_then(|each| each.get("parallel"))
            .and_then(Value::as_bool)
            != Some(false)
        {
            continue;
        }
        if nodes.len() + 3 * (plans.len() + 1) > MAX_GRAPH_NODES {
            return Err(format!(
                "{name}: serial for_each exceeds the graph node limit"
            ));
        }
        let plan = loop {
            ordinal += 1;
            let seed = format!("__serial_{ordinal}_seed");
            let head = format!("__serial_{ordinal}_head");
            let body = format!("__serial_{ordinal}_body");
            if ![&seed, &head, &body]
                .iter()
                .any(|id| nodes.contains_key(*id))
            {
                break Plan {
                    seed,
                    head,
                    body,
                    incoming: false,
                };
            }
        };
        plans.insert(name.to_owned(), plan);
    }
    if plans.is_empty() {
        return Ok(BTreeMap::new());
    }
    let private: BTreeSet<_> = plans
        .values()
        .flat_map(|plan| {
            [
                plan.seed.to_owned(),
                plan.head.to_owned(),
                plan.body.to_owned(),
            ]
        })
        .collect();
    for (name, node) in nodes.iter_mut() {
        for key in ["next", "select", "parallel", "tiers"] {
            if let Some(route) = node.get_mut(key) {
                redirect(route, &mut plans, &private, true, MAX_ROUTE_DEPTH)
                    .map_err(|message| format!("{name}: {message}"))?;
            }
        }
        if let Some(until) = node
            .get_mut("for_each")
            .and_then(|each| each.get_mut("until"))
        {
            redirect(until, &mut plans, &private, false, MAX_ROUTE_DEPTH)
                .map_err(|message| format!("{name}: {message}"))?;
        }
    }
    let mut generated = Vec::with_capacity(3 * plans.len());
    for (name, node) in nodes.iter_mut() {
        if let Some(plan) = plans.get(name) {
            let fields = node
                .as_object_mut()
                .ok_or_else(|| format!("{name}: expected a node"))?;
            expand(name, fields, plan, &mut generated)
                .map_err(|error| format!("{name}: {error}"))?;
        }
    }
    nodes.extend(generated);
    Ok(plans
        .into_iter()
        .map(|(name, plan)| (name, plan.seed))
        .collect())
}

const MAX_ROUTE_DEPTH: usize = 64;

fn redirect(
    value: &mut Value,
    plans: &mut BTreeMap<String, Plan>,
    private: &BTreeSet<String>,
    ordinary: bool,
    remaining: usize,
) -> Result<(), &'static str> {
    let next = remaining.checked_sub(1).ok_or("route nesting too deep")?;
    match value {
        Value::String(target) => {
            if private.contains(target) {
                return Err("unknown node");
            }
            if let Some(plan) = plans.get_mut(target) {
                plan.incoming |= ordinary;
                *target = plan.seed.to_owned();
            }
        }
        Value::Array(entries) => {
            for entry in entries {
                redirect(entry, plans, private, ordinary, next)?;
            }
        }
        Value::Object(fields) => {
            let ordinary = ordinary
                && !["back", "restart"]
                    .iter()
                    .any(|key| fields.get(*key).and_then(Value::as_bool) == Some(true));
            for key in ["to", "select", "tiers", "arms", "next"] {
                if let Some(route) = fields.get_mut(key) {
                    redirect(route, plans, private, ordinary, next)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn positive(value: Option<&Value>, field: &str) -> Result<u32, String> {
    value
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(|| format!("{field} must be a positive integer"))
}

fn expand(
    name: &str,
    result: &mut Fields,
    plan: &Plan,
    generated: &mut Vec<(String, Value)>,
) -> Result<(), String> {
    let mut body = std::mem::take(result);
    let Some(Value::Object(mut each)) = body.remove("for_each") else {
        return Err("for_each must be a mapping".to_owned());
    };
    for key in each.keys() {
        if !matches!(key.as_str(), "items" | "parallel" | "max_iterations") {
            return Err(format!("unsupported serial for_each key: {key}"));
        }
    }
    let budget = body
        .entry("budget")
        .or_insert_with(|| Value::Object(Fields::new()))
        .as_object_mut()
        .ok_or_else(|| "budget must be a mapping".to_owned())?;
    let (limit, calls) = if let Some(max_iterations) = each.get("max_iterations") {
        (
            positive(Some(max_iterations), "for_each.max_iterations")?,
            match budget.get("max_firings") {
                Some(value) => positive(Some(value), "budget.max_firings")?,
                None => 1,
            },
        )
    } else if let Some(max_firings) = budget.get("max_firings") {
        (positive(Some(max_firings), "budget.max_firings")?, 1)
    } else {
        return Err(
            "for_each.max_iterations or budget.max_firings is required".to_owned(),
        );
    };
    let iterations = calls
        .checked_mul(limit)
        .ok_or_else(|| "serial for_each firing budget overflow".to_owned())?;
    let visits = iterations
        .checked_add(calls)
        .ok_or_else(|| "serial for_each header budget overflow".to_owned())?;
    budget.insert("max_firings".to_owned(), Value::from(iterations));
    let mut seed = Fields::new();
    let mut head = Fields::new();
    for key in ["scope", "fresh_workspace", "run_on_cancel", "cancel_group"] {
        if let Some(value) = body.get(key) {
            if !value.is_boolean() && !value.is_string() {
                return Err(format!("invalid {key}"));
            }
            for fields in [&mut seed, &mut head, &mut *result] {
                fields.insert(key.to_owned(), value.to_owned());
            }
        }
    }
    if let Some(join) = body.remove("join") {
        seed.insert("join".to_owned(), join);
    }
    for key in ["next", "select", "parallel", "tiers", "fallthrough"] {
        if let Some(route) = body.remove(key) {
            result.insert(key.to_owned(), route);
        }
    }
    let mut bindings = Bindings::default();
    for key in ["run", "step", "config"] {
        if let Some(value) = body.get_mut(key) {
            bindings.render(value, MAX_ROUTE_DEPTH)?;
        }
    }
    if let Some(Value::String(condition)) = body.get_mut("if") {
        expr::parse(condition)?;
        let raw = !condition.trim_start().starts_with("${{");
        bindings.rewrite(condition, raw, false);
    }
    let items = match each.remove("items") {
        Some(Value::Array(items)) => {
            if items.len() > limit as usize {
                return Err("for_each.items exceeds max_iterations".to_owned());
            }
            serde_json::to_string(&items).map_err(|error| error.to_string())?
        }
        Some(Value::String(mut source)) => {
            expr::parse(&source).map_err(|error| format!("for_each.items: {error}"))?;
            let wrapped = source.trim_start().starts_with("${{");
            if plan.incoming {
                bindings.rewrite(&mut source, !wrapped, true);
            }
            let text = source.trim();
            let inner = if wrapped {
                &text[3..text.len() - 2]
            } else {
                text
            };
            format!("concat([], {inner})")
        }
        _ => return Err("for_each.items must be a list or expression".to_owned()),
    };
    let mut state = Fields::new();
    state.insert(
        "items".to_owned(),
        Value::String(format!("${{{{ {items} }}}}")),
    );
    state.insert("index".to_owned(), Value::from(0));
    state.insert("results".to_owned(), Value::Array(Vec::new()));
    let mut advance = String::from(
        "{items: input.items, index: input.index + 1, results: concat(input.results, [output])",
    );
    if bindings.source {
        let source = if plan.incoming {
            "${{ inputs[0] }}"
        } else {
            "${{ input }}"
        };
        state.insert("source".to_owned(), Value::from(source));
        advance.push_str(", source: input.source");
    }
    if bindings.sources {
        state.insert("sources".to_owned(), Value::from("${{ inputs }}"));
        advance.push_str(", sources: input.sources");
    }
    advance.push('}');
    for (fields, budget) in [
        (&mut seed, calls),
        (&mut head, visits),
        (&mut *result, calls),
    ] {
        fields.insert("step".to_owned(), Value::from("noop"));
        fields.insert("budget".to_owned(), json!({"max_firings": budget}));
    }
    seed.insert("config".to_owned(), Value::Object(state));
    seed.insert(
        "next".to_owned(),
        json!({"to": plan.head, "when": "success()"}),
    );
    head.insert("join".to_owned(), Value::from("any"));
    head.insert("if".to_owned(), Value::from("inputs[0] != null"));
    head.insert("config".to_owned(), Value::from("${{ inputs[0] }}"));
    head.insert("select".to_owned(), json!({
        "fallthrough": "error",
        "arms": [
            {"when": format!("success() && output.index < len(output.items) && len(output.items) <= {limit}"), "to": plan.body},
            {"when": "success() && output.index == len(output.items)", "to": name, "map": "output.results"}
        ]
    }));
    let when = if body.contains_key("if") {
        "success() || skipped()"
    } else {
        "success()"
    };
    body.insert(
        "next".to_owned(),
        json!({
            "when": when,
            "to": plan.head,
            "back": true,
            "map": advance
        }),
    );
    result.insert("config".to_owned(), Value::from("${{ inputs[0] }}"));
    generated.push((plan.seed.to_owned(), Value::Object(seed)));
    generated.push((plan.head.to_owned(), Value::Object(head)));
    generated.push((plan.body.to_owned(), Value::Object(body)));
    Ok(())
}

#[derive(Default)]
struct Bindings {
    source: bool,
    sources: bool,
}

impl Bindings {
    fn render(&mut self, value: &mut Value, remaining: usize) -> Result<(), &'static str> {
        let next = remaining.checked_sub(1).ok_or("binding nesting too deep")?;
        match value {
            Value::String(text) if text.contains("${{") => self.rewrite(text, false, false),
            Value::Array(items) => {
                for item in items {
                    self.render(item, next)?;
                }
            }
            Value::Object(fields) if !(fields.len() == 1 && fields.contains_key("$secret")) => {
                for item in fields.values_mut() {
                    self.render(item, next)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn rewrite(&mut self, text: &mut String, raw: bool, seed: bool) {
        let bytes = text.as_bytes();
        let mut cursor = 0;
        let mut copied = 0;
        let mut rewritten = String::new();
        let mut expression = raw;
        let mut braces = 0usize;
        let mut quote = None;
        while cursor < bytes.len() {
            let byte = bytes[cursor];
            if byte == b'\\' {
                cursor += 2;
                continue;
            }
            if !expression {
                if bytes[cursor..].starts_with(b"${{") {
                    expression = true;
                    cursor += 3;
                } else {
                    cursor += 1;
                }
                continue;
            }
            if let Some(mark) = quote {
                if byte == mark {
                    quote = None;
                }
            } else if byte == b'\'' || byte == b'"' {
                quote = Some(byte);
            } else if byte == b'{' {
                braces += 1;
            } else if byte == b'}' && braces > 0 {
                braces -= 1;
            } else if !raw && bytes[cursor..].starts_with(b"}}") {
                expression = false;
                cursor += 1;
            } else if byte.is_ascii_alphabetic() || byte == b'_' {
                let start = cursor;
                cursor += 1;
                while cursor < bytes.len()
                    && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_')
                {
                    cursor += 1;
                }
                if text[..start].trim_end().ends_with('.')
                    || text[cursor..].trim_start().starts_with(':')
                {
                    continue;
                }
                let replacement = match (&text[start..cursor], seed) {
                    ("input" | "token", true) => "inputs[0]",
                    ("item", false) => "input.items[input.index]",
                    ("index", false) => "input.index",
                    ("input" | "token", false) => {
                        self.source = true;
                        "input.source"
                    }
                    ("inputs", false) => {
                        self.sources = true;
                        "input.sources"
                    }
                    _ => continue,
                };
                rewritten.push_str(&text[copied..start]);
                rewritten.push_str(replacement);
                copied = cursor;
                continue;
            }
            cursor += 1;
        }
        if copied != 0 {
            rewritten.push_str(&text[copied..]);
            *text = rewritten;
        }
    }
}
