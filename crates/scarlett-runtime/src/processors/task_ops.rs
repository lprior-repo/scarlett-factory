use crate::processors::js::{TypeError, length_prefixed, opt_prop, prop, strict_eq};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub enum DeltaOp {
    Add { task: Value },
    Update { task: Value },
    Remove { id: Option<Value> },
}

impl DeltaOp {
    pub fn to_json(&self) -> Value {
        match self {
            Self::Add { task } => json!({"op": "add", "task": task}),
            Self::Update { task } => json!({"op": "update", "task": task}),
            Self::Remove { id: Some(id) } => json!({"op": "remove", "id": id}),
            Self::Remove { id: None } => json!({"op": "remove"}),
        }
    }
}

pub fn nested<'a>(value: Option<&'a Value>, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().fold(value, |node, key| opt_prop(node, key))
}

pub fn snapshot_tasks(snapshot: Option<&Value>) -> Vec<Value> {
    match nested(snapshot, &["metadata", "value", "tasks"]) {
        Some(Value::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

pub fn parse_delta_ops(delta: &Value) -> Result<Vec<DeltaOp>, TypeError> {
    match nested(Some(delta), &["metadata", "delta", "ops"]) {
        Some(Value::Array(ops)) => ops.iter().map(parse_op).collect(),
        _ => Ok(Vec::new()),
    }
}

fn parse_op(op: &Value) -> Result<DeltaOp, TypeError> {
    let task = || match prop(Some(op), "task")? {
        Some(task) => Ok(task.clone()),
        None => Ok(Value::Null),
    };
    match prop(Some(op), "op")? {
        Some(Value::String(kind)) if kind == "remove" => Ok(DeltaOp::Remove {
            id: prop(Some(op), "id")?.cloned(),
        }),
        Some(Value::String(kind)) if kind == "add" => Ok(DeltaOp::Add { task: task()? }),
        _ => Ok(DeltaOp::Update { task: task()? }),
    }
}

fn position(list: &[Value], id: Option<&Value>) -> Result<Option<usize>, TypeError> {
    for (index, item) in list.iter().enumerate() {
        if strict_eq(prop(Some(item), "id")?, id) {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

fn apply_ops_in_place(tasks: &mut Vec<Value>, ops: &[DeltaOp]) -> Result<(), TypeError> {
    for op in ops {
        match op {
            DeltaOp::Remove { id } => {
                if let Some(index) = position(tasks, id.as_ref())? {
                    tasks.remove(index);
                }
            }
            DeltaOp::Add { task } | DeltaOp::Update { task } => {
                let id = prop(Some(task), "id")?;
                let mut replaced = false;
                for current in tasks.iter_mut() {
                    if strict_eq(prop(Some(current), "id")?, id) {
                        *current = task.clone();
                        replaced = true;
                        break;
                    }
                }
                if !replaced {
                    tasks.push(task.clone());
                }
            }
        }
    }
    Ok(())
}

pub fn apply_ops(tasks: &[Value], ops: &[DeltaOp]) -> Result<Vec<Value>, TypeError> {
    let mut next = tasks.to_vec();
    apply_ops_in_place(&mut next, ops)?;
    Ok(next)
}

pub fn effective_prior_tasks(
    snapshot: &[Value],
    deltas: &[Vec<DeltaOp>],
) -> Result<Vec<Value>, TypeError> {
    let mut tasks = snapshot.to_vec();
    for ops in deltas {
        apply_ops_in_place(&mut tasks, ops)?;
    }
    Ok(tasks)
}

pub fn fingerprint(task: &Value) -> Result<String, TypeError> {
    Ok(format!(
        "{}{}{}{}",
        length_prefixed(prop(Some(task), "id")?)?,
        length_prefixed(prop(Some(task), "status")?)?,
        length_prefixed(prop(Some(task), "content")?)?,
        length_prefixed(prop(Some(task), "activeForm")?)?,
    ))
}

pub fn cache_key(tasks: &[Value]) -> Result<String, TypeError> {
    let parts = tasks
        .iter()
        .map(fingerprint)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("tasks:{}", parts.join("|")))
}
