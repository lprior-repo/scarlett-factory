use super::{Dag, Error, Fields, MAX_GRAPH_NODES, Source, Value};
use std::collections::BTreeSet;

pub(super) fn add(dag: &mut Dag, at: &mut Source, step: Value, path: &str) -> Result<(), Error> {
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
    let branches = validate(at, branches, path, dag.nodes.len())?;
    fields.insert("step".into(), Value::from("noop"));
    dag.add(at, Value::Object(fields), path)?;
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
            dag.add(at, step, &location)?;
        }
        ends.append(&mut dag.previous);
    }
    dag.previous = ends;
    Ok(())
}

fn validate(
    at: &Source,
    branches: Vec<Value>,
    path: &str,
    existing: usize,
) -> Result<Vec<Vec<Value>>, Error> {
    let mut labels = BTreeSet::new();
    let mut count = existing
        .checked_add(1)
        .ok_or_else(|| at.error(path, "too many expanded steps"))?;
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
        count = count
            .checked_add(steps.len())
            .ok_or_else(|| at.error(&location, "too many expanded steps"))?;
        if !branch.is_empty() || steps.is_empty() || count > MAX_GRAPH_NODES {
            return Err(at.error(&location, "invalid branch step count or fields"));
        }
        for (offset, step) in steps.iter().enumerate() {
            let location = format!("{location}/steps/{offset}");
            validate_step(at, step, &location)?;
        }
        result.push(steps);
    }
    Ok(result)
}

fn validate_step(at: &Source, step: &Value, path: &str) -> Result<(), Error> {
    let fields: &Fields = step
        .as_object()
        .ok_or_else(|| at.error(path, "expected a step mapping"))?;
    if ["needs", "finish", "together", "choose", "on_error"]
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
