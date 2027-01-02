use crate::processors::js::{TypeError, prop};
use crate::processors::task_ops::{DeltaOp, fingerprint};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Key {
    Undefined,
    Null,
    Bool(bool),
    Number(u64),
    Text(String),
    Node(usize),
    Fresh,
}

fn key_of(id: Option<&Value>, node: Option<usize>) -> Key {
    match id {
        None => Key::Undefined,
        Some(Value::Null) => Key::Null,
        Some(Value::Bool(flag)) => Key::Bool(*flag),
        Some(Value::Number(number)) => match number.as_f64() {
            Some(float) => Key::Number(if float == 0.0 { 0 } else { float.to_bits() }),
            None => Key::Number(f64::NAN.to_bits()),
        },
        Some(Value::String(text)) => Key::Text(text.clone()),
        Some(Value::Array(_) | Value::Object(_)) => node.map_or(Key::Fresh, Key::Node),
    }
}

pub fn diff_tasks(
    prior: &[Value],
    current: &[Value],
    shared: bool,
) -> Result<Vec<DeltaOp>, TypeError> {
    let mut prior_by_id: HashMap<Key, usize> = HashMap::new();
    for (index, task) in prior.iter().enumerate() {
        prior_by_id.insert(key_of(prop(Some(task), "id")?, Some(index)), index);
    }
    let mut current_keys = Vec::with_capacity(current.len());
    for (index, task) in current.iter().enumerate() {
        let node = shared.then_some(index);
        current_keys.push(key_of(prop(Some(task), "id")?, node));
    }
    let current_ids: HashSet<&Key> = current_keys.iter().collect();

    let mut ops = Vec::new();
    for (task, key) in current.iter().zip(&current_keys) {
        match prior_by_id.get(key) {
            None => ops.push(DeltaOp::Add { task: task.clone() }),
            Some(&before) => {
                let Some(previous) = prior.get(before) else {
                    continue;
                };
                if fingerprint(previous)? != fingerprint(task)? {
                    ops.push(DeltaOp::Update { task: task.clone() });
                }
            }
        }
    }
    for (index, task) in prior.iter().enumerate() {
        let id = prop(Some(task), "id")?;
        if !current_ids.contains(&key_of(id, Some(index))) {
            ops.push(DeltaOp::Remove { id: id.cloned() });
        }
    }
    Ok(ops)
}
