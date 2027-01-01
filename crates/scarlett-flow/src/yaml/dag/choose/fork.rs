use super::{Builder, first_id, text};
use crate::limits::MAX_GRAPH_NODES;
use serde_json::{Value, json};
use std::collections::BTreeSet;

impl Builder<'_> {
    pub(super) fn together(&mut self, id: String, together: Value) -> Result<(), &'static str> {
        self.enter("control flow nested deeper than depth 2")?;
        let Value::Object(mut together) = together else {
            return Err("together must be a mapping");
        };
        let Some(Value::Array(branches)) = together.remove("branches") else {
            return Err("together requires branches");
        };
        if !together.is_empty() || branches.is_empty() || branches.len() > MAX_GRAPH_NODES {
            return Err("invalid together branches");
        }
        self.descend("/together")?;
        let base: String = self.path.as_str().into();
        self.insert(id.as_str().into(), json!({"step":"noop"}))?;
        self.tails.clear();
        self.together += 1;
        let mut labels: BTreeSet<String> = BTreeSet::new();
        let mut targets = Vec::new();
        let mut exits = Vec::new();
        for (index, branch) in branches.into_iter().enumerate() {
            let location = text(format_args!("{base}/branches/{index}"))?;
            *self.path = location.as_str().into();
            let Value::Object(mut branch) = branch else {
                return Err("expected a branch mapping");
            };
            let label = branch.remove("label").ok_or("branch requires label")?;
            let label = label.as_str().ok_or("expected branch label")?;
            if label.trim().is_empty() || label.len() > 128 || !labels.insert(label.into()) {
                return Err("expected a unique branch label");
            }
            let Some(Value::Array(steps)) = branch.remove("steps") else {
                return Err("branch requires steps");
            };
            if !branch.is_empty() {
                return Err("invalid branch step count or fields");
            }
            targets.push(Value::String(first_id(&steps)?));
            let steps_path = text(format_args!("{location}/steps"))?;
            exits.push(self.run_branch(steps, &steps_path)?);
        }
        self.together -= 1;
        self.depth -= 1;
        *self.path = base;
        for exit in exits {
            for (name, producer) in exit.new {
                if self.outputs.contains_key(&name) {
                    return Err("duplicate output identifier across together branches");
                }
                self.bind(name, producer);
            }
            if exit.tails.is_empty() {
                return Err("together branch has no tail");
            }
            self.tails.extend(exit.tails);
        }
        self.nodes
            .get_mut(&id)
            .and_then(Value::as_object_mut)
            .ok_or("missing fork node")?
            .insert("parallel".into(), Value::Array(targets));
        Ok(())
    }
}
