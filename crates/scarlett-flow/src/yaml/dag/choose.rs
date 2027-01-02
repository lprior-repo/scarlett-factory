use super::{Error, Fields, Source, identifier};
use crate::limits::MAX_GRAPH_NODES;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};

mod decision;
mod fork;

pub(super) const MAX_NESTING_DEPTH: usize = 2;

pub(super) fn lower(at: &mut Source, root: &mut Fields) -> Result<bool, Error> {
    let Some(steps) = root.get("steps").and_then(Value::as_array) else {
        return Ok(false);
    };
    if !contains_choose(steps) {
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

fn contains_choose(steps: &[Value]) -> bool {
    let mut pending: Vec<&Value> = steps.iter().collect();
    while let Some(step) = pending.pop() {
        if step.get("choose").is_some() {
            return true;
        }
        let branches = step
            .get("together")
            .and_then(|together| together.get("branches"))
            .and_then(Value::as_array);
        for branch in branches.into_iter().flatten() {
            pending.extend(branch.get("steps").and_then(Value::as_array).into_iter().flatten());
        }
    }
    false
}

struct Builder<'a> {
    path: &'a mut String,
    nodes: Fields,
    outputs: BTreeMap<String, String>,
    hidden: BTreeSet<String>,
    tails: Vec<String>,
    heads: Vec<String>,
    head_first: bool,
    guarded: BTreeSet<String>,
    fan_in: bool,
    ended: bool,
    order: Vec<String>,
    depth: u8,
    together: u8,
    terminal: String,
}

struct Exit {
    tails: Vec<String>,
    ended: bool,
    new: BTreeMap<String, String>,
}

fn build(steps: Vec<Value>, path: &mut String) -> Result<(Fields, String), &'static str> {
    if steps.is_empty() || steps.len() >= MAX_GRAPH_NODES {
        return Err("invalid step count");
    }
    let mut builder = Builder {
        path,
        terminal: "__choice_result".into(),
        nodes: Fields::new(),
        outputs: BTreeMap::new(),
        hidden: BTreeSet::new(),
        order: Vec::new(),
        tails: Vec::new(),
        heads: Vec::new(),
        head_first: true,
        guarded: BTreeSet::new(),
        fan_in: false,
        ended: false,
        depth: 0,
        together: 0,
    };
    let terminal: String = builder.terminal.as_str().into();
    builder.nodes.insert(
        terminal,
        json!({"step":"noop", "join":"any", "config":"${{ input }}"}),
    );
    builder.sequence(steps, "/steps")?;
    if !builder.ended {
        builder.path.clear();
        builder.descend("/steps")?;
        return Err("every branch must end with finish; workflow must end with finish");
    }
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
    fn insert(&mut self, id: String, mut fields: Value) -> Result<(), &'static str> {
        if self.nodes.len() >= MAX_GRAPH_NODES {
            return Err("too many expanded choice nodes");
        }
        if self.nodes.contains_key(&id) {
            return Err("duplicate or reserved step identifier");
        }
        if self.ended {
            return Err("steps after finish are unsupported");
        }
        if std::mem::take(&mut self.fan_in) {
            fields
                .as_object_mut()
                .ok_or("invalid node")?
                .insert("join".into(), Value::from("any"));
        }
        if self.head_first {
            self.heads.push(id.clone());
            self.head_first = false;
        }
        let heads = std::mem::take(&mut self.heads);
        for tail in std::mem::take(&mut self.tails) {
            let guarded = self.guarded.contains(&tail);
            let parent = self
                .nodes
                .get_mut(&tail)
                .and_then(Value::as_object_mut)
                .ok_or("invalid predecessor")?;
            let target = if heads.is_empty() {
                id.as_str().into()
            } else {
                heads[0].as_str().into()
            };
            if guarded {
                parent.insert(
                    "parallel".into(),
                    Value::from([super::policy::success_route(&target)]),
                );
            } else {
                parent.insert("next".into(), Value::String(target));
            }
        }
        self.tails.push(id.as_str().into());
        self.nodes.insert(id, fields);
        Ok(())
    }

    fn expression(&self, value: &str) -> Result<String, &'static str> {
        super::references::rewrite(value, &self.outputs).map_err(|error| {
            let hidden = self.hidden.iter().any(|alias| mentions(value, alias));
            if hidden && error == "unknown output reference" {
                "output is not provided by every choose branch"
            } else {
                error
            }
        })
    }

    fn sequence(&mut self, steps: Vec<Value>, base: &str) -> Result<(), &'static str> {
        if steps.is_empty() || steps.len() > MAX_GRAPH_NODES {
            return Err("invalid branch step count");
        }
        let mut steps = steps.into_iter().enumerate().peekable();
        while let Some((index, step)) = steps.next() {
            *self.path = text(format_args!("{base}/{index}"))?;
            let following: Option<String> = steps
                .peek()
                .and_then(|(_, next)| next.get("id"))
                .and_then(Value::as_str)
                .map(Into::into);
            self.step(step, following.as_deref())?;
        }
        Ok(())
    }

    fn step(&mut self, step: Value, following: Option<&str>) -> Result<(), &'static str> {
        let (id, mut fields) = unpack(step)?;
        if ["retry", "timeout", "on_error"]
            .iter()
            .any(|key| fields.contains_key(*key))
        {
            return Err("retry, timeout and on_error are not supported in workflows that use choose");
        }
        if let Some(choose) = fields.remove("choose") {
            if !fields.is_empty() {
                return Err("choose must be a standalone action; needs is unsupported with choose");
            }
            return self.choose(id, choose, following);
        }
        if let Some(together) = fields.remove("together") {
            if !fields.is_empty() {
                return Err("together must be a standalone action");
            }
            return self.together(id, together);
        }
        if fields.len() != 1 {
            return Err("choice sequences require standalone set or finish; needs is unsupported");
        }
        if let Some(set) = fields.remove("set") {
            return self.set(id, set);
        }
        self.finish(id, fields)
    }

    fn set(&mut self, id: String, set: Value) -> Result<(), &'static str> {
        self.descend("/set")?;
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
        self.descend("/value")?;
        let expression = self.expression(&value)?;
        let config = text(format_args!("${{{{ {expression} }}}}"))?;
        let producer: String = id.as_str().into();
        let node = json!({"step":"noop", "config":config});
        let fallible = node.as_object().is_some_and(super::policy::fallible);
        self.insert(id, node)?;
        if fallible {
            self.guarded.insert(producer.as_str().into());
        }
        self.hidden.remove(&output);
        self.bind(output, producer);
        Ok(())
    }

    fn finish(&mut self, id: String, mut fields: Fields) -> Result<(), &'static str> {
        let Some(Value::Object(action)) = fields.remove("finish") else {
            return Err("choice sequences support only set, finish, choose and together");
        };
        if self.together > 0 {
            return Err("finish is not allowed inside together");
        }
        if action.len() != 1 {
            return Err("finish requires only result");
        }
        self.descend("/finish/result")?;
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
        let Some(source) = self.outputs.get(name) else {
            return Err(if self.hidden.contains(name) {
                "output is not provided by every choose branch"
            } else {
                "unknown branch result"
            });
        };
        let config = text(format_args!("${{{{ nodes.{source}.output }}}}"))?;
        let node = json!({"step":"noop", "config":config, "next":self.terminal});
        self.insert(id, node)?;
        self.tails.clear();
        self.ended = true;
        Ok(())
    }

    fn bind(&mut self, name: String, producer: String) {
        self.order.push(name.as_str().into());
        self.outputs.insert(name, producer);
    }

    fn descend(&mut self, suffix: &str) -> Result<(), &'static str> {
        self.path
            .write_str(suffix)
            .map_err(|_| "path formatting failed")
    }

    fn enter(&mut self, what: &'static str) -> Result<(), &'static str> {
        if usize::from(self.depth) >= MAX_NESTING_DEPTH {
            return Err(what);
        }
        self.depth += 1;
        Ok(())
    }

    fn run_branch(&mut self, steps: Vec<Value>, base: &str) -> Result<Exit, &'static str> {
        let mark = self.order.len();
        self.tails.clear();
        self.heads.clear();
        self.head_first = true;
        self.fan_in = false;
        self.ended = false;
        self.sequence(steps, base)?;
        let mut new = BTreeMap::new();
        for name in self.order.drain(mark..) {
            if let Some(entry) = self.outputs.remove_entry(&name) {
                new.insert(entry.0, entry.1);
            }
        }
        self.fan_in = false;
        let exit = Exit {
            tails: std::mem::take(&mut self.tails),
            ended: self.ended,
            new,
        };
        self.heads.clear();
        self.head_first = true;
        self.ended = false;
        Ok(exit)
    }
}

fn text(args: fmt::Arguments<'_>) -> Result<String, &'static str> {
    let mut out = String::new();
    out.write_fmt(args).map_err(|_| "text formatting failed")?;
    Ok(out)
}

fn mentions(value: &str, alias: &str) -> bool {
    value.split('$').skip(1).any(|part| {
        std::iter::once(part)
            .chain(part.strip_prefix("step."))
            .filter_map(|name| name.strip_prefix(alias))
            .any(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    })
}

fn first_id(steps: &[Value]) -> Result<String, &'static str> {
    steps
        .first()
        .and_then(|step| step.get("id"))
        .and_then(Value::as_str)
        .map(Into::into)
        .ok_or("branch requires first step id")
}
