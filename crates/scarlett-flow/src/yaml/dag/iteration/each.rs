
use super::expression::{Names, SEED_ROOTS};
use super::{Failure, check_literal_len, Fields, Lowered, MAX_ITEMS, fail, field_expression, output_name, positive, reject_unknown, template};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const BODY_ROOTS: [&str; 7] = ["item", "index", "nodes", "params", "env", "run", "kv"];
const KEYS: [&str; 7] = ["items", "max_items", "concurrency", "output", "value", "step", "config"];

pub(super) fn lower(
    id: &str,
    mut spec: Fields,
    outputs: &BTreeMap<String, String>,
) -> Result<Lowered, Failure> {
    reject_unknown(&spec, &KEYS)?;
    let max_items = positive(&mut spec, "max_items", MAX_ITEMS)?;
    let concurrency = positive(&mut spec, "concurrency", MAX_ITEMS)?;
    let output = output_name(&mut spec)?;
    let mut producers = BTreeSet::new();
    let items = items_expression(outputs, &mut spec, max_items, &mut producers)?;
    let body = body_node(outputs, &mut spec, &mut producers, &format!("{id}__gather"))?;
    let name = |part: &str| format!("{id}__{part}");
    let (guard, each, work, gather) = (name("items"), name("each"), name("body"), name("gather"));
    let mut guard_node = Fields::new();
    guard_node.insert("step".into(), Value::from("noop"));
    guard_node.insert("config".into(), template(&format!("concat([], {items})")));
    guard_node.insert(
        "select".into(),
        json!({"fallthrough": "error", "arms": [
            {"when": "success() && len(output) == 0", "to": id},
            {"when": format!("success() && len(output) <= {max_items}"), "to": each},
        ]}),
    );
    let mut each_node = Fields::new();
    each_node.insert("step".into(), Value::from("noop"));
    each_node.insert(
        "for_each".into(),
        json!({"items": "${{ input }}", "max_parallel": concurrency, "until": gather, "fail_fast": true}),
    );
    each_node.insert("next".into(), Value::from(work.as_str()));
    let mut gather_node = Fields::new();
    gather_node.insert("step".into(), Value::from("noop"));
    gather_node.insert("config".into(), template("pluck(inputs, 'value')"));
    gather_node.insert("next".into(), Value::from(id));
    let mut result = Fields::new();
    result.insert("step".into(), Value::from("noop"));
    result.insert("join".into(), Value::from("any"));
    result.insert("config".into(), template("inputs[0]"));
    Ok(Lowered {
        links: vec![
            (each.clone(), vec![guard.clone()]),
            (work.clone(), vec![each.clone()]),
            (gather.clone(), vec![work.clone()]),
            (id.to_owned(), vec![guard.clone(), gather.clone()]),
        ],
        nodes: vec![
            (guard.clone(), guard_node),
            (each, each_node),
            (work, body),
            (gather, gather_node),
            (id.to_owned(), result),
        ],
        entry: guard,
        producers,
        edges: 5,
        output,
    })
}

fn items_expression(
    outputs: &BTreeMap<String, String>,
    spec: &mut Fields,
    max_items: u32,
    producers: &mut BTreeSet<String>,
) -> Result<String, Failure> {
    let names = Names { bindings: &[], roots: &SEED_ROOTS };
    let items = field_expression(outputs, &names, spec, "items", producers)?;
    check_literal_len(&items, max_items)?;
    Ok(items)
}

fn body_node(
    outputs: &BTreeMap<String, String>,
    spec: &mut Fields,
    producers: &mut BTreeSet<String>,
    gather: &str,
) -> Result<Fields, Failure> {
    let mut node = Fields::new();
    node.insert("next".into(), Value::from(gather));
    let names = Names { bindings: &[], roots: &BODY_ROOTS };
    match (spec.contains_key("value"), spec.contains_key("step")) {
        (true, false) if !spec.contains_key("config") => {
            let value = field_expression(outputs, &names, spec, "value", producers)?;
            node.insert("step".into(), Value::from("noop"));
            node.insert("config".into(), template(&value));
        }
        (false, true) => {
            let Some(Value::String(step)) = spec.remove("step") else {
                return Err(fail("step", "step must be a step kind name"));
            };
            node.insert("step".into(), Value::String(step));
            if let Some(config) = spec.remove("config") {
                node.insert("config".into(), config);
            }
        }
        _ => {
            return Err(fail(
                "",
                "provide either value, or step with config (not both)",
            ));
        }
    }
    Ok(node)
}
