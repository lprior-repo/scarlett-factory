
use super::expression::{CONTEXT_ROOTS, Names, SEED_ROOTS};
use super::{text, Failure, check_literal_len, Fields, Lowered, MAX_ITEMS, MAX_ITERATIONS, fail, field_expression, output_name, positive, reject_unknown, template};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

enum Shape {
    Items { max: u32 },
    Until { condition: String, max: u32 },
    While { condition: String, max: u32 },
}

struct Plan {
    seed: Fields,
    body_value: String,
    child: Option<String>,
    shape: Shape,
    output: String,
}

pub(super) fn reduce(
    id: &str,
    mut spec: Fields,
    outputs: &BTreeMap<String, String>,
) -> Result<Lowered, Failure> {
    reject_unknown(&spec, &["items", "max_items", "initial", "value", "output"])?;
    let max = positive(&mut spec, "max_items", MAX_ITEMS)?;
    let output = output_name(&mut spec)?;
    let mut producers = BTreeSet::new();
    let seed_names = Names { bindings: &[], roots: &SEED_ROOTS };
    let items = field_expression(outputs, &seed_names, &mut spec, "items", &mut producers)?;
    check_literal_len(&items, max)?;
    let initial = field_expression(outputs, &seed_names, &mut spec, "initial", &mut producers)?;
    let names = Names {
        bindings: &[("acc", "input.acc"), ("index", "input.index"), ("item", "input.items[input.index]")],
        roots: &CONTEXT_ROOTS,
    };
    let body_value = field_expression(outputs, &names, &mut spec, "value", &mut producers)?;
    let mut seed = Fields::new();
    seed.insert("items".into(), template(&format!("concat([], {items})")));
    seed.insert("index".into(), Value::from(0));
    seed.insert("acc".into(), template(&initial));
    let plan = Plan { seed, body_value, child: None, shape: Shape::Items { max }, output };
    assemble(id, plan, producers)
}

pub(super) fn repeat(
    id: &str,
    mut spec: Fields,
    outputs: &BTreeMap<String, String>,
) -> Result<Lowered, Failure> {
    reject_unknown(&spec, &["initial", "value", "for_each", "until", "while", "max_iterations", "output"])?;
    let max = positive(&mut spec, "max_iterations", MAX_ITERATIONS)?;
    let output = output_name(&mut spec)?;
    let mut producers = BTreeSet::new();
    let seed_names = Names { bindings: &[], roots: &SEED_ROOTS };
    let initial = field_expression(outputs, &seed_names, &mut spec, "initial", &mut producers)?;
    let body_names = Names {
        bindings: &[("acc", "input.acc"), ("index", "input.index")],
        roots: &CONTEXT_ROOTS,
    };
    let child = match spec.remove("for_each") {
        Some(Value::Object(fields)) if !spec.contains_key("value") => Some(child_source(fields)?),
        Some(_) => return Err(fail("for_each", "provide a foreach mapping instead of value")),
        None => None,
    };
    let body_value = if child.is_some() {
        String::new()
    } else {
        field_expression(outputs, &body_names, &mut spec, "value", &mut producers)?
    };
    let head_names = Names {
        bindings: &[("acc", "output.acc"), ("index", "output.index")],
        roots: &CONTEXT_ROOTS,
    };
    let shape = match (spec.contains_key("until"), spec.contains_key("while")) {
        (true, false) => Shape::Until {
            condition: field_expression(outputs, &head_names, &mut spec, "until", &mut producers)?,
            max,
        },
        (false, true) => Shape::While {
            condition: field_expression(outputs, &head_names, &mut spec, "while", &mut producers)?,
            max,
        },
        _ => return Err(fail("", "provide exactly one of until or while")),
    };
    let mut seed = Fields::new();
    seed.insert("index".into(), Value::from(0));
    seed.insert("acc".into(), template(&initial));
    assemble(id, Plan { seed, body_value, child, shape, output }, producers)
}

fn child_source(mut fields: Fields) -> Result<String, Failure> {
    if fields.contains_key("output") {
        return Err(fail("for_each", "nested foreach output is implicit"));
    }
    fields.insert("output".into(), Value::from("iteration_result"));
    let document = json!({"version":"scarlett/v1", "steps":[
        {"id":"iteration", "for_each":fields},
        {"id":"finish", "finish":{"result":"iteration_result"}}
    ]});
    let source = serde_json::to_string(&document).map_err(|_| fail("for_each", "cannot encode foreach body"))?;
    crate::yaml::load(&source).map_err(|error| fail("for_each", format!("invalid foreach body: {error}")))?;
    Ok(source)
}

fn assemble(id: &str, plan: Plan, producers: BTreeSet<String>) -> Result<Lowered, Failure> {
    let name = |part: &str| format!("{id}__{part}");
    let (arms, visits, advance) = routing(id, &name("body"), &plan.shape)?;
    let mut seed_node = Fields::new();
    seed_node.insert("step".into(), Value::from("noop"));
    seed_node.insert("config".into(), Value::Object(plan.seed));
    seed_node.insert("next".into(), json!({"to": name("head"), "when": "success()"}));
    let mut head_node = Fields::new();
    head_node.insert("step".into(), Value::from("noop"));
    head_node.insert("join".into(), Value::from("any"));
    head_node.insert("if".into(), Value::from("inputs[0] != null"));
    head_node.insert("config".into(), template("inputs[0]"));
    head_node.insert("budget".into(), json!({"max_firings": visits}));
    head_node.insert("select".into(), json!({"fallthrough": "error", "arms": arms}));
    let mut body_node = Fields::new();
    let advance = if let Some(source) = plan.child {
        body_node.insert("step".into(), Value::from("workflow"));
        body_node.insert("config".into(), json!({"workflow":source,"input":"${{ input.acc }}"}));
        advance.replace("acc: output", "acc: output.result")
    } else {
        body_node.insert("step".into(), Value::from("noop"));
        body_node.insert("config".into(), template(&plan.body_value));
        advance
    };
    body_node.insert("budget".into(), json!({"max_firings": visits - 1}));
    body_node.insert(
        "next".into(),
        json!({"when": "success()", "to": name("head"), "back": true, "map": advance}),
    );
    let mut result = Fields::new();
    result.insert("step".into(), Value::from("noop"));
    result.insert("config".into(), template("inputs[0]"));
    let mut links = Vec::new();
    links.extend([
        (name("head"), name("seed")),
        (name("body"), name("head")),
        (id.into(), name("head")),
    ]);
    let mut nodes = Vec::new();
    nodes.extend([
        (name("seed"), seed_node),
        (name("head"), head_node),
        (name("body"), body_node),
        (id.into(), result),
    ]);
    Ok(Lowered {
        links,
        nodes,
        entry: name("seed"),
        producers,
        edges: 4,
        output: plan.output,
    })
}

fn routing(id: &str, body: &str, shape: &Shape) -> Result<(Value, u32, String), Failure> {
    let done = |when: String| json!({"when": when, "to": id, "map": "output.acc"});
    let run = |when: String| json!({"when": when, "to": body});
    match shape {
        Shape::Items { max } => {
            let within = text(format_args!("success() && output.index < len(output.items) && len(output.items) <= {max}"))?;
            Ok((
                json!([
                    run(within),
                    done("success() && output.index == len(output.items)".into()),
                ]),
                max + 1,
                "{items: input.items, index: input.index + 1, acc: output}".into(),
            ))
        }
        Shape::Until { condition, max } => Ok((
            json!([
                done(format!("success() && output.index > 0 && ({condition})")),
                run(format!("success() && output.index < {max}")),
            ]),
            max + 1,
            "{index: input.index + 1, acc: output}".into(),
        )),
        Shape::While { condition, max } => Ok((
            json!([
                run(format!("success() && ({condition}) && output.index < {max}")),
                done(format!("success() && not({condition})")),
            ]),
            max + 1,
            "{index: input.index + 1, acc: output}".into(),
        )),
    }
}
