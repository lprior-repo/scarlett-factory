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

impl Plan {
    fn new(ordinal: usize) -> Self {
        Self {
            seed: format!("__serial_{ordinal}_seed"),
            head: format!("__serial_{ordinal}_head"),
            body: format!("__serial_{ordinal}_body"),
            incoming: false,
        }
    }

    fn collides(&self, nodes: &Fields) -> bool {
        nodes.contains_key(&self.seed)
            || nodes.contains_key(&self.head)
            || nodes.contains_key(&self.body)
    }
}

pub(super) fn lower(nodes: &mut Fields) -> Result<BTreeMap<String, String>, String> {
    assert!(nodes.len() <= MAX_GRAPH_NODES);
    assert!(!nodes.is_empty());
    let mut plans = BTreeMap::new();
    let mut ordinal = 0;
    for (name, node) in nodes.iter() {
        if !is_serial_for_each(node) {
            continue;
        }
        check_node_budget(name, nodes, &plans)?;
        let plan = pick_plan(name, nodes, &mut ordinal)?;
        plans.insert(name.to_owned(), plan);
    }
    if plans.is_empty() {
        return Ok(BTreeMap::new());
    }
    assert!(plans.len() <= MAX_GRAPH_NODES);
    let private = collect_private(&plans);
    redirect_nodes(nodes, &mut plans, &private)?;
    let mut generated = Vec::with_capacity(3 * plans.len());
    expand_nodes(nodes, &plans, &mut generated)?;
    nodes.extend(generated);
    Ok(plans
        .into_iter()
        .map(|(name, plan)| (name, plan.seed))
        .collect())
}

fn is_serial_for_each(node: &Value) -> bool {
    node.get("for_each")
        .and_then(|each| each.get("parallel"))
        .and_then(Value::as_bool)
        == Some(false)
}

fn redirect_nodes(
    nodes: &mut Fields,
    plans: &mut BTreeMap<String, Plan>,
    private: &BTreeSet<String>,
) -> Result<(), String> {
    for (name, node) in nodes.iter_mut() {
        redirect_node(name, node, plans, private)?;
    }
    Ok(())
}

fn expand_nodes(
    nodes: &mut Fields,
    plans: &BTreeMap<String, Plan>,
    generated: &mut Vec<(String, Value)>,
) -> Result<(), String> {
    for (name, node) in nodes.iter_mut() {
        if let Some(plan) = plans.get(name) {
            let fields = node
                .as_object_mut()
                .ok_or_else(|| format!("{name}: expected a node"))?;
            expand(name, fields, plan, generated).map_err(|error| format!("{name}: {error}"))?;
        }
    }
    Ok(())
}

fn budget_error(name: &str) -> String {
    format!("{name}: serial for_each exceeds the graph node limit")
}

fn serial_extra(name: &str, plans: &BTreeMap<String, Plan>) -> Result<usize, String> {
    let count = plans
        .len()
        .checked_add(1)
        .ok_or_else(|| budget_error(name))?;
    3usize.checked_mul(count).ok_or_else(|| budget_error(name))
}

fn check_node_budget(
    name: &str,
    nodes: &Fields,
    plans: &BTreeMap<String, Plan>,
) -> Result<(), String> {
    assert!(plans.len() <= MAX_GRAPH_NODES);
    assert!(nodes.len() <= MAX_GRAPH_NODES);
    let extra = serial_extra(name, plans)?;
    let nodes_after = nodes
        .len()
        .checked_add(extra)
        .ok_or_else(|| budget_error(name))?;
    if nodes_after > MAX_GRAPH_NODES {
        return Err(budget_error(name));
    }
    Ok(())
}

fn pick_plan(name: &str, nodes: &Fields, ordinal: &mut usize) -> Result<Plan, String> {
    let mut plan = None;
    for _ in 0..MAX_GRAPH_NODES {
        *ordinal = ordinal
            .checked_add(1)
            .ok_or_else(|| format!("{name}: serial for_each name collision"))?;
        let candidate = Plan::new(*ordinal);
        if !candidate.collides(nodes) {
            plan = Some(candidate);
            break;
        }
    }
    let Some(plan) = plan else {
        return Err("serial for_each name collision".into());
    };
    Ok(plan)
}

fn collect_private(plans: &BTreeMap<String, Plan>) -> BTreeSet<String> {
    assert!(plans.len() <= MAX_GRAPH_NODES);
    plans
        .values()
        .flat_map(|plan| {
            [
                plan.seed.to_owned(),
                plan.head.to_owned(),
                plan.body.to_owned(),
            ]
        })
        .collect()
}

fn redirect_node(
    name: &str,
    node: &mut Value,
    plans: &mut BTreeMap<String, Plan>,
    private: &BTreeSet<String>,
) -> Result<(), String> {
    assert!(plans.len() <= MAX_GRAPH_NODES);
    for key in ["next", "select", "parallel", "tiers"] {
        if let Some(route) = node.get_mut(key) {
            redirect(route, plans, private, true, MAX_ROUTE_DEPTH)
                .map_err(|message| format!("{name}: {message}"))?;
        }
    }
    if let Some(until) = node
        .get_mut("for_each")
        .and_then(|each| each.get_mut("until"))
    {
        redirect(until, plans, private, false, MAX_ROUTE_DEPTH)
            .map_err(|message| format!("{name}: {message}"))?;
    }
    Ok(())
}

const MAX_ROUTE_DEPTH: usize = 64;
const MAX_ROUTE_STEPS: usize = 4096;

fn redirect_string(
    target: &mut String,
    plans: &mut BTreeMap<String, Plan>,
    private: &BTreeSet<String>,
    ordinary: bool,
) -> Result<(), &'static str> {
    if private.contains(target) {
        return Err("unknown node");
    }
    if let Some(plan) = plans.get_mut(target) {
        plan.incoming |= ordinary;
        *target = plan.seed.to_owned();
    }
    Ok(())
}

fn route_disabled(fields: &Fields) -> bool {
    ["back", "restart"]
        .iter()
        .any(|key| fields.get(*key).and_then(Value::as_bool) == Some(true))
}

fn ordinary_route(fields: &Fields, ordinary: bool) -> bool {
    ordinary && !route_disabled(fields)
}

fn is_route_key(key: &str) -> bool {
    matches!(key, "to" | "select" | "tiers" | "arms" | "next")
}

fn push_route_entries<'a>(
    stack: &mut Vec<(&'a mut Value, bool, usize)>,
    entries: &'a mut [Value],
    ordinary: bool,
    next: usize,
) {
    for entry in entries {
        stack.push((entry, ordinary, next));
    }
}

fn push_route_fields<'a>(
    stack: &mut Vec<(&'a mut Value, bool, usize)>,
    fields: &'a mut Fields,
    ordinary: bool,
    next: usize,
) {
    let ordinary = ordinary_route(fields, ordinary);
    for (key, route) in fields.iter_mut() {
        if is_route_key(key) {
            stack.push((route, ordinary, next));
        }
    }
}

fn redirect(
    value: &mut Value,
    plans: &mut BTreeMap<String, Plan>,
    private: &BTreeSet<String>,
    ordinary: bool,
    remaining: usize,
) -> Result<(), &'static str> {
    let mut stack: Vec<(&mut Value, bool, usize)> = Vec::with_capacity(64);
    stack.push((value, ordinary, remaining));
    for _ in 0..MAX_ROUTE_STEPS {
        let Some((value, ordinary, remaining)) = stack.pop() else {
            break;
        };
        let next = remaining.checked_sub(1).ok_or("route nesting too deep")?;
        match value {
            Value::String(target) => {
                redirect_string(target, plans, private, ordinary)?;
            }
            Value::Array(entries) => {
                push_route_entries(&mut stack, entries, ordinary, next);
            }
            Value::Object(fields) => {
                push_route_fields(&mut stack, fields, ordinary, next);
            }
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("route nesting too large");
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
    assert!(!name.is_empty());
    let mut body = std::mem::take(result);
    let Some(Value::Object(mut each)) = body.remove("for_each") else {
        return Err("for_each must be a mapping".to_owned());
    };
    validate_each_keys(&each)?;
    let (limit, calls) = resolve_budget(&mut body, &mut each)?;
    let mut seed = Fields::new();
    let mut head = Fields::new();
    seed_head_header(&mut body, &mut seed, &mut head, &mut *result)?;
    let mut bindings = Bindings::default();
    render_bindings(&mut body, &mut bindings)?;
    let items = items_expr(&mut each, plan, &mut bindings, limit)?;
    let (state, advance) = build_state(&bindings, plan, items);
    let mut header = Header {
        name,
        body: &mut body,
        seed: &mut seed,
        head: &mut head,
        result,
        plan,
        generated,
    };
    header.install(HeaderState {
        state,
        advance,
        limit,
        calls,
    })
}

fn validate_each_keys(each: &Fields) -> Result<(), String> {
    for key in each.keys() {
        if key.is_empty() {
            return Err("unsupported serial for_each key: empty".into());
        }
        if !matches!(key.as_str(), "items" | "parallel" | "max_iterations") {
            return Err(format!("unsupported serial for_each key: {key}"));
        }
    }
    Ok(())
}

fn resolve_budget(body: &mut Fields, each: &mut Fields) -> Result<(u32, u32), String> {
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
        return Err("for_each.max_iterations or budget.max_firings is required".to_owned());
    };
    let iterations = calls
        .checked_mul(limit)
        .ok_or_else(|| "serial for_each firing budget overflow".to_owned())?;
    iterations
        .checked_add(calls)
        .ok_or_else(|| "serial for_each header budget overflow".to_owned())?;
    budget.insert("max_firings".to_owned(), Value::from(iterations));
    Ok((limit, calls))
}

fn header_value_is_valid(value: &Value) -> bool {
    value.is_boolean() || value.is_string()
}

fn seed_head_header(
    body: &mut Fields,
    seed: &mut Fields,
    head: &mut Fields,
    result: &mut Fields,
) -> Result<(), String> {
    assert!(!body.is_empty());
    for key in ["scope", "fresh_workspace", "run_on_cancel", "cancel_group"] {
        if let Some(value) = body.get(key) {
            if !header_value_is_valid(value) {
                return Err(format!("invalid {key}"));
            }
            for fields in [&mut *seed, &mut *head, &mut *result] {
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
    Ok(())
}

fn render_bindings(body: &mut Fields, bindings: &mut Bindings) -> Result<(), &'static str> {
    assert!(!body.is_empty());
    for key in ["run", "step", "config"] {
        if let Some(value) = body.get_mut(key) {
            bindings.render(value, MAX_ROUTE_DEPTH)?;
        }
    }
    if let Some(Value::String(condition)) = body.get_mut("if") {
        expr::parse(condition).map_err(|_| "invalid expression")?;
        let raw = !condition.trim_start().starts_with("${{");
        bindings.rewrite(condition, raw, false);
    }
    Ok(())
}

fn items_expr(
    each: &mut Fields,
    plan: &Plan,
    bindings: &mut Bindings,
    limit: u32,
) -> Result<String, String> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    let items = match each.remove("items") {
        Some(Value::Array(items)) => {
            if items.len() > limit {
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
    Ok(items)
}

fn build_state(bindings: &Bindings, plan: &Plan, items: String) -> (Fields, String) {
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
    (state, advance)
}

struct HeaderState {
    state: Fields,
    advance: String,
    limit: u32,
    calls: u32,
}

struct Header<'a> {
    name: &'a str,
    body: &'a mut Fields,
    seed: &'a mut Fields,
    head: &'a mut Fields,
    result: &'a mut Fields,
    plan: &'a Plan,
    generated: &'a mut Vec<(String, Value)>,
}

fn set_budget(fields: &mut Fields, budget: u32) {
    fields.insert("step".to_owned(), Value::from("noop"));
    fields.insert("budget".to_owned(), json!({"max_firings": budget}));
}

impl Header<'_> {
    fn install(&mut self, state: HeaderState) -> Result<(), String> {
        let HeaderState {
            state,
            advance,
            limit,
            calls,
        } = state;
        set_budget(self.seed, calls);
        let visits = calls
            .checked_mul(limit)
            .and_then(|v| v.checked_add(calls))
            .ok_or("serial for_each header budget overflow")?;
        set_budget(self.head, visits);
        set_budget(self.result, calls);
        self.seed.insert("config".to_owned(), Value::Object(state));
        self.seed.insert(
            "next".to_owned(),
            json!({"to": self.plan.head, "when": "success()"}),
        );
        self.install_head(limit);
        self.install_body(advance);
        self.result
            .insert("config".to_owned(), Value::from("${{ inputs[0] }}"));
        self.push_generated();
        Ok(())
    }

    fn install_head(&mut self, limit: u32) {
        self.head.insert("join".to_owned(), Value::from("any"));
        self.head
            .insert("if".to_owned(), Value::from("inputs[0] != null"));
        self.head
            .insert("config".to_owned(), Value::from("${{ inputs[0] }}"));
        self.head.insert(
            "select".to_owned(),
            json!({
                "fallthrough": "error",
                "arms": [
                    {"when": format!("success() && output.index < len(output.items) && len(output.items) <= {limit}"), "to": self.plan.body},
                    {"when": "success() && output.index == len(output.items)", "to": self.name, "map": "output.results"}
                ]
            }),
        );
    }

    fn install_body(&mut self, advance: String) {
        let when = if self.body.contains_key("if") {
            "success() || skipped()"
        } else {
            "success()"
        };
        let arm = json!({
            "when": when,
            "to": self.plan.head,
            "back": true,
            "map": advance
        });
        if self.body.get("tolerates_failure") != Some(&Value::Bool(true)) {
            self.body.insert(
                "select".into(),
                json!({"fallthrough": "error", "arms": [arm]}),
            );
            return;
        }
        let failed = advance.replacen(
            "concat(input.results, [output])",
            "concat(input.results, [{status: status, output: output}])",
            1,
        );
        self.body.insert(
            "select".into(),
            json!({
                "fallthrough": "error",
                "arms": [
                    arm,
                    {"when": "always()", "to": self.plan.head, "back": true, "map": failed}
                ]
            }),
        );
    }

    fn push_generated(&mut self) {
        self.generated.push((
            self.plan.seed.to_owned(),
            Value::Object(std::mem::take(&mut *self.seed)),
        ));
        self.generated.push((
            self.plan.head.to_owned(),
            Value::Object(std::mem::take(&mut *self.head)),
        ));
        self.generated.push((
            self.plan.body.to_owned(),
            Value::Object(std::mem::take(&mut *self.body)),
        ));
    }
}

#[derive(Default)]
struct Bindings {
    source: bool,
    sources: bool,
}

fn is_secret_only(fields: &Fields) -> bool {
    fields.len() == 1 && fields.contains_key("$secret")
}

fn push_binding_values<'a>(stack: &mut Vec<(&'a mut Value, usize)>, values: &'a mut [Value], next: usize) {
    for value in values {
        stack.push((value, next));
    }
}

fn push_binding_fields<'a>(stack: &mut Vec<(&'a mut Value, usize)>, fields: &'a mut Fields, next: usize) {
    if is_secret_only(fields) {
        return;
    }
    for value in fields.values_mut() {
        stack.push((value, next));
    }
}

impl Bindings {
    fn render(&mut self, value: &mut Value, remaining: usize) -> Result<(), &'static str> {
        let mut stack: Vec<(&mut Value, usize)> = Vec::with_capacity(64);
        stack.push((value, remaining));
        let mut steps = 0usize;
        while let Some((value, remaining)) = stack.pop() {
            if steps >= MAX_ROUTE_STEPS {
                return Err("binding nesting too large");
            }
            steps += 1;
            let next = remaining.checked_sub(1).ok_or("binding nesting too deep")?;
            match value {
                Value::String(text) if text.contains("${{") => self.rewrite(text, false, false),
                Value::Array(values) => {
                    push_binding_values(&mut stack, values, next);
                }
                Value::Object(fields) => {
                    push_binding_fields(&mut stack, fields, next);
                }
                _ => {}
            }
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
            assert!(copied <= cursor);
            let byte = bytes[cursor];
            if byte == b'\\' {
                cursor += 2;
                continue;
            }
            if !expression {
                cursor = advance_plain(bytes, cursor, &mut expression);
                continue;
            }
            if update_quote(&mut quote, byte) {
                cursor += 1;
                continue;
            }
            if byte == b'{' {
                braces += 1;
            } else if byte == b'}' && braces > 0 {
                braces -= 1;
            } else if !raw && bytes[cursor..].starts_with(b"}}") {
                expression = false;
                cursor += 1;
            } else if is_identifier_start(byte) {
                let start = cursor;
                cursor = identifier_end(bytes, cursor + 1);
                if let Some(replacement) = self.replacement(text, start, cursor, seed) {
                    rewritten.push_str(&text[copied..start]);
                    rewritten.push_str(replacement);
                    copied = cursor;
                }
                continue;
            }
            cursor += 1;
        }
        if copied != 0 {
            rewritten.push_str(&text[copied..]);
            *text = rewritten;
        }
    }

    fn replacement(
        &mut self,
        text: &str,
        start: usize,
        end: usize,
        seed: bool,
    ) -> Option<&'static str> {
        if text[..start].trim_end().ends_with('.') || text[end..].trim_start().starts_with(':') {
            return None;
        }
        match (&text[start..end], seed) {
            ("input" | "token", true) => Some("inputs[0]"),
            ("item", false) => Some("input.items[input.index]"),
            ("index", false) => Some("input.index"),
            ("input" | "token", false) => {
                self.source = true;
                Some("input.source")
            }
            ("inputs", false) => {
                self.sources = true;
                Some("input.sources")
            }
            _ => None,
        }
    }
}

fn advance_plain(bytes: &[u8], cursor: usize, expression: &mut bool) -> usize {
    if bytes[cursor..].starts_with(b"${{") {
        *expression = true;
        cursor + 3
    } else {
        cursor + 1
    }
}

fn update_quote(quote: &mut Option<u8>, byte: u8) -> bool {
    match *quote {
        Some(mark) => {
            if byte == mark {
                *quote = None;
            }
            true
        }
        None if byte == b'\'' || byte == b'"' => {
            *quote = Some(byte);
            true
        }
        None => false,
    }
}

fn is_identifier_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_'
}

fn identifier_end(bytes: &[u8], mut cursor: usize) -> usize {
    while cursor < bytes.len() && (bytes[cursor].is_ascii_alphanumeric() || bytes[cursor] == b'_') {
        cursor += 1;
    }
    cursor
}
