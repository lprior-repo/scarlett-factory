use super::{Error, Fields, Source, identifier};
use crate::limits::MAX_GRAPH_NODES;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn lower(at: &mut Source, root: &mut Fields) -> Result<bool, Error> {
    let Some(steps) = root.get("steps").and_then(Value::as_array) else {
        return Ok(false);
    };
    if !steps.iter().any(|step| step.get("choose").is_some()) {
        return Ok(false);
    }
    let steps = match root.remove("steps") {
        Some(Value::Array(steps)) => steps,
        _ => return Err(at.error("/steps", "steps must be a list")),
    };
    let mut path = String::from("/steps");
    let result = build(steps, &mut path).map_err(|message| at.error(&path, message))?;
    if root
        .insert("finish".into(), Value::String(result.1))
        .is_some()
    {
        return Err(at.error("/finish", "finish declared twice"));
    }
    root.insert("nodes".into(), Value::Object(result.0));
    Ok(true)
}

struct Builder<'a> {
    path: &'a mut String,
    aliases: Vec<String>,
    nodes: Fields,
    outputs: BTreeMap<String, String>,
    previous: Option<String>,
    terminal: String,
}

fn build(steps: Vec<Value>, path: &mut String) -> Result<(Fields, String), &'static str> {
    if steps.is_empty() || steps.len() >= MAX_GRAPH_NODES {
        return Err("invalid step count");
    }
    let mut builder = Builder {
        path,
        aliases: Vec::new(),
        terminal: "__choice_result".into(),
        nodes: Fields::new(),
        outputs: BTreeMap::new(),
        previous: None,
    };
    builder.nodes.insert(
        builder.terminal.to_owned(),
        json!({"step":"noop", "join":"any", "config":"${{ input }}"}),
    );
    let mut remaining = steps.into_iter().enumerate();
    let decision = remaining
        .by_ref()
        .find_map(|(index, step)| {
            *builder.path = format!("/steps/{index}");
            if step.get("choose").is_some() {
                Some(Ok(step))
            } else {
                builder.action(step, false).err().map(Err)
            }
        })
        .ok_or("missing choose")??;
    let (id, mut fields) = unpack(decision)?;
    let choose = fields.remove("choose").ok_or("missing choose")?;
    if !fields.is_empty() {
        return Err("choose must be a standalone action; needs is unsupported with choose");
    }
    let decision_path = format!("{}/choose", builder.path);
    *builder.path = decision_path.to_owned();
    let fallback = builder.decision(&id, choose)?;
    *builder.path = format!("{decision_path}/otherwise");
    let suffix: Vec<_> = remaining.collect();
    if suffix
        .first()
        .and_then(|(_, step)| step.get("id"))
        .and_then(Value::as_str)
        != Some(fallback.as_str())
    {
        return Err("otherwise must name the immediately following step");
    }
    builder.previous = None;
    builder.sequence(suffix, "/steps")?;
    Ok((builder.nodes, builder.terminal))
}

fn unpack(step: Value) -> Result<(String, Fields), &'static str> {
    let Value::Object(mut fields) = step else {
        return Err("expected a step mapping");
    };
    let Some(Value::String(id)) = fields.remove("id") else {
        return Err("step requires id");
    };
    if !identifier(&id) {
        return Err("expected a valid identifier");
    }
    Ok((id, fields))
}

impl Builder<'_> {
    fn insert(&mut self, id: String, fields: Value) -> Result<(), &'static str> {
        if self.nodes.len() >= MAX_GRAPH_NODES {
            return Err("too many expanded choice nodes");
        }
        if self.nodes.contains_key(&id) {
            return Err("duplicate or reserved step identifier");
        }
        if let Some(previous) = self.previous.take() {
            let node = self
                .nodes
                .get_mut(&previous)
                .and_then(Value::as_object_mut)
                .ok_or("invalid predecessor")?;
            node.insert("next".into(), Value::String(id.to_owned()));
        }
        self.previous = Some(id.to_owned());
        self.nodes.insert(id, fields);
        Ok(())
    }

    fn action(&mut self, step: Value, finish_allowed: bool) -> Result<bool, &'static str> {
        let (id, mut fields) = unpack(step)?;
        if fields.len() != 1 {
            return Err("choice sequences require standalone set or finish; needs is unsupported");
        }
        if let Some(set) = fields.remove("set") {
            self.path.push_str("/set");
            let Value::Object(mut set) = set else {
                return Err("set must be a mapping");
            };
            if set.len() != 2 {
                return Err("set requires only output and value");
            }
            let Some(Value::String(output)) = set.remove("output") else {
                return Err("set requires output");
            };
            let Some(Value::String(value)) = set.remove("value") else {
                return Err("set requires an expression string");
            };
            if !identifier(&output) || self.outputs.contains_key(&output) {
                return Err("expected a unique output identifier in this branch");
            }
            self.path.push_str("/value");
            let expression = super::references::rewrite(&value, &self.outputs)?;
            self.insert(
                id.to_owned(),
                json!({"step":"noop", "config":format!("${{{{ {expression} }}}}")}),
            )?;
            self.aliases.push(output.to_owned());
            self.outputs.insert(output, id);
            return Ok(false);
        }
        self.finish(id, fields, finish_allowed)
    }

    fn finish(
        &mut self,
        id: String,
        mut fields: Fields,
        allowed: bool,
    ) -> Result<bool, &'static str> {
        if !allowed {
            return Err("only set actions may precede choose");
        }
        let Some(Value::Object(action)) = fields.remove("finish") else {
            return Err(
                "choice sequences support only set and terminal finish; nested choose is unsupported",
            );
        };
        if action.len() != 1 {
            return Err("finish requires only result");
        }
        self.path.push_str("/finish/result");
        let name = action
            .get("result")
            .and_then(Value::as_str)
            .ok_or("finish requires result")?;
        let name = match name
            .strip_prefix("$step.")
            .or_else(|| name.strip_prefix('$'))
        {
            Some(name) => name,
            None => name,
        };
        let source = self.outputs.get(name).ok_or("unknown branch result")?;
        let node = json!({"step":"noop", "config":format!("${{{{ nodes.{source}.output }}}}"), "next":self.terminal});
        self.insert(id, node)?;
        self.previous = None;
        Ok(true)
    }

    fn sequence(&mut self, steps: Vec<(usize, Value)>, base: &str) -> Result<(), &'static str> {
        if steps.is_empty() || steps.len() > MAX_GRAPH_NODES {
            return Err("invalid branch step count");
        }
        let last = steps.len() - 1;
        steps
            .into_iter()
            .enumerate()
            .try_for_each(|(ordinal, (index, step))| {
                *self.path = format!("{base}/{index}");
                let finished = self.action(step, true)?;
                if finished != (ordinal == last) {
                    return Err(
                        "every branch must end with finish; steps after finish are unsupported",
                    );
                }
                Ok(())
            })
    }

    fn decision(&mut self, id: &str, choose: Value) -> Result<String, &'static str> {
        let Value::Object(mut choose) = choose else {
            return Err("choose must be a mapping");
        };
        if choose.len() != 2 {
            return Err("choose requires only branches and otherwise");
        }
        let Some(Value::Array(branches)) = choose.remove("branches") else {
            return Err("choose requires branches list");
        };
        let Some(Value::String(fallback)) = choose.remove("otherwise") else {
            return Err("choose requires otherwise step id");
        };
        if branches.is_empty() || branches.len() >= MAX_GRAPH_NODES {
            return Err("invalid branch count");
        }
        self.insert(id.to_owned(), json!({"step":"noop"}))?;
        let baseline = self.aliases.len();
        let base = self.path.to_owned();
        let mut arms = Vec::new();
        for (index, branch) in branches.into_iter().enumerate() {
            *self.path = format!("{base}/branches/{index}");
            self.previous = None;
            arms.push(self.branch(branch)?);
            self.aliases.drain(baseline..).for_each(|alias| {
                self.outputs.remove(&alias);
            });
        }
        arms.push(json!({"to":fallback}));
        let node = self
            .nodes
            .get_mut(id)
            .and_then(Value::as_object_mut)
            .ok_or("missing decision node")?;
        node.insert("select".into(), Value::Array(arms));
        Ok(fallback)
    }

    fn branch(&mut self, branch: Value) -> Result<Value, &'static str> {
        let Value::Object(mut branch) = branch else {
            return Err("branch must be a mapping");
        };
        if branch.len() != 2 {
            return Err("branch requires only when and steps");
        }
        let Some(Value::String(when)) = branch.remove("when") else {
            return Err("branch requires when expression");
        };
        let Some(Value::Array(steps)) = branch.remove("steps") else {
            return Err("branch requires steps list");
        };
        let first = steps
            .first()
            .and_then(|step| step.get("id"))
            .and_then(Value::as_str)
            .ok_or("branch requires first step id")?
            .to_owned();
        let base = self.path.to_owned();
        *self.path = format!("{base}/when");
        let when = super::references::rewrite(&when, &self.outputs)?;
        self.sequence(
            steps.into_iter().enumerate().collect(),
            &format!("{base}/steps"),
        )?;
        Ok(json!({"to":first,"when":when}))
    }
}
