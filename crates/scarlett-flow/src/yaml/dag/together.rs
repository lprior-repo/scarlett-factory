use super::{Dag, Error, Fields, MAX_GRAPH_NODES, Source, Value};
use std::collections::BTreeSet;

/// Maximum nesting depth of a `together` control: a top-level `together`
/// is depth 1 and a `together` inside one of its branches is depth 2.
/// A `together` inside a depth-2 branch (depth 3) is rejected.
pub(super) const MAX_TOGETHER_DEPTH: usize = super::choose::MAX_NESTING_DEPTH;

pub(super) fn add(dag: &mut Dag, at: &mut Source, step: Value, path: &str) -> Result<(), Error> {
    add_at_depth(dag, at, step, path, 1)
}

/// Expand one `together` control at `depth` (1-based).
///
/// The fork is the `together` step itself (a `noop` node). Each branch
/// starts at the fork, and after all branches the following step depends
/// on every branch tail: the branch tails form the join. A nested
/// `together` inside a branch expands the same way, so its fork depends
/// on the branch predecessor and its branch tails join into the next
/// step of the enclosing branch.
fn add_at_depth(
    dag: &mut Dag,
    at: &mut Source,
    step: Value,
    path: &str,
    depth: usize,
) -> Result<(), Error> {
    let Value::Object(mut fields) = step else {
        return Err(at.error(path, "expected a step mapping"));
    };
    let Some(Value::Object(mut together)) = fields.remove("together") else {
        return Err(at.error(path, "together must be a mapping"));
    };
    let Some(Value::Array(branches)) = together.remove("branches") else {
        return Err(at.error(path, "together requires branches"));
    };
    if !together.is_empty() || branches.is_empty() || branches.len() > MAX_GRAPH_NODES {
        return Err(at.error(path, "invalid together branches"));
    }
    if fields.keys().any(|key| key != "id" && key != "needs") {
        return Err(at.error(path, "together must be a standalone action"));
    }
    let fork = fields
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| at.error(path, "step requires id"))?
        .to_owned();
    let branches = validate(at, branches, path, dag.nodes.len(), depth)?;
    fields.insert("step".into(), Value::from("noop"));
    dag.add(at, Value::Object(fields), path)?; // fork
    let mut ends = Vec::new();
    ends.try_reserve(branches.len())
        .map_err(|_| at.error(path, "branch allocation failed"))?;
    for (index, steps) in branches.into_iter().enumerate() {
        dag.previous.clear();
        dag.previous
            .try_reserve(1)
            .map_err(|_| at.error(path, "branch allocation failed"))?;
        dag.previous.push(fork.to_owned());
        for (offset, step) in steps.into_iter().enumerate() {
            let location = format!("{path}/together/branches/{index}/steps/{offset}");
            if step.as_object().is_some_and(|fields| fields.contains_key("together")) {
                if depth >= MAX_TOGETHER_DEPTH {
                    return Err(at.error(
                        &location,
                        "together nested deeper than depth 2",
                    ));
                }
                add_at_depth(dag, at, step, &location, depth + 1)?;
            } else {
                dag.add(at, step, &location)?;
            }
        }
        ends.append(&mut dag.previous);
    }
    dag.previous = ends; // join: the next step depends on every branch tail
    Ok(())
}

fn validate(
    at: &Source,
    branches: Vec<Value>,
    path: &str,
    existing: usize,
    depth: usize,
) -> Result<Vec<Vec<Value>>, Error> {
    let mut labels = BTreeSet::new();
    let mut result = Vec::new();
    result
        .try_reserve(branches.len())
        .map_err(|_| at.error(path, "branch allocation failed"))?;
    for (index, branch) in branches.into_iter().enumerate() {
        let location = format!("{path}/together/branches/{index}");
        let Value::Object(mut branch) = branch else {
            return Err(at.error(&location, "expected a branch mapping"));
        };
        let label = branch
            .remove("label")
            .ok_or_else(|| at.error(&location, "branch requires label"))?;
        let label = label
            .as_str()
            .ok_or_else(|| at.error(&location, "expected branch label"))?;
        if label.trim().is_empty() || label.len() > 128 || !labels.insert(label.to_owned()) {
            return Err(at.error(&location, "expected a unique branch label"));
        }
        let Some(Value::Array(steps)) = branch.remove("steps") else {
            return Err(at.error(&location, "branch requires steps"));
        };
        if !branch.is_empty() || steps.is_empty() {
            return Err(at.error(&location, "invalid branch step count or fields"));
        }
        for (offset, step) in steps.iter().enumerate() {
            validate_branch_step(at, step, &format!("{location}/steps/{offset}"), depth)?;
        }
        result.push(steps);
    }
    let count = existing
        .checked_add(1)
        .and_then(|count| count.checked_add(expanded_count(&result)))
        .ok_or_else(|| at.error(path, "too many expanded steps"))?;
    if count > MAX_GRAPH_NODES {
        return Err(at.error(path, "too many expanded steps"));
    }
    Ok(result)
}

fn validate_branch_step(at: &Source, step: &Value, path: &str, depth: usize) -> Result<(), Error> {
    let fields: &Fields = step
        .as_object()
        .ok_or_else(|| at.error(path, "expected a step mapping"))?;
    if fields.contains_key("together") {
        if depth >= MAX_TOGETHER_DEPTH {
            return Err(at.error(path, "together nested deeper than depth 2"));
        }
        if fields.keys().any(|key| key != "id" && key != "together") {
            return Err(at.error(path, "together must be a standalone action"));
        }
        let Some(Value::Object(together)) = fields.get("together") else {
            return Err(at.error(path, "together must be a mapping"));
        };
        let Some(Value::Array(branches)) = together.get("branches") else {
            return Err(at.error(path, "together requires branches"));
        };
        if together.len() != 1 || branches.is_empty() || branches.len() > MAX_GRAPH_NODES {
            return Err(at.error(path, "invalid together branches"));
        }
        // Validate the nested control recursively; its expanded count is
        // already counted by the enclosing `validate` pass.
        validate(at, branches.clone(), path, 0, depth + 1)?;
        return Ok(());
    }
    if ["needs", "finish", "choose", "on_error"]
        .iter()
        .any(|key| fields.contains_key(*key))
    {
        return Err(at.error(
            path,
            "branch steps must be serial actions without escapes or nested control flow",
        ));
    }
    Ok(())
}

/// Number of nodes a `together` expands to: one fork plus one node per
/// branch step, counting a nested `together` step as its own fork plus
/// its branch steps recursively.
fn expanded_count(branches: &[Vec<Value>]) -> usize {
    let mut count = 0usize;
    for steps in branches {
        for step in steps {
            count = count.saturating_add(expanded_step_count(step));
        }
    }
    count
}

fn expanded_step_count(step: &Value) -> usize {
    let Some(fields) = step.as_object() else {
        return 1;
    };
    let Some(Value::Object(together)) = fields.get("together") else {
        return 1;
    };
    let Some(Value::Array(branches)) = together.get("branches") else {
        return 1;
    };
    let mut count: usize = 1; // the nested fork
    for branch in branches {
        let Some(fields) = branch.as_object() else {
            count = count.saturating_add(1);
            continue;
        };
        let Some(Value::Array(steps)) = fields.get("steps") else {
            count = count.saturating_add(1);
            continue;
        };
        for step in steps {
            count = count.saturating_add(expanded_step_count(step));
        }
    }
    count
}
