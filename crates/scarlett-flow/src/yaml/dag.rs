use super::{Error, Source, pointer};
use crate::limits::{MAX_GRAPH_EDGES, MAX_GRAPH_NODES};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

mod ask;
mod choose;
mod policy;
mod iteration;
mod references;
mod together;

type Fields = Map<String, Value>;

pub(super) fn lower(at: &mut Source, root: &mut Fields) -> Result<(), Error> {
    if root.remove("version").as_ref().and_then(Value::as_str) != Some("scarlett/v1") {
        return Err(at.error("/version", "expected scarlett/v1"));
    }
    if root.contains_key("nodes") || root.contains_key("entry") || root.contains_key("entries") {
        return Err(at.error(
            "/steps",
            "steps derive entries from needs; cannot mix graph forms",
        ));
    }
    if let Some(trigger) = root.remove("when") {
        if !trigger.as_object().is_some_and(|fields| {
            fields.len() == 1
                && fields
                    .get("manual")
                    .and_then(Value::as_object)
                    .is_some_and(Map::is_empty)
        }) {
            return Err(at.error("/when", "expected manual: {}"));
        }
    }
    if choose::lower(at, root)? {
        return Ok(());
    }
    let Some(Value::Array(steps)) = root.remove("steps") else {
        return Err(at.error("/steps", "steps must be a list"));
    };
    if steps.is_empty() || steps.len() > MAX_GRAPH_NODES {
        return Err(at.error("/steps", "invalid step count"));
    }
    let mut dag = Dag::new().map_err(|error| at.error("/steps", error))?;
    for (index, step) in steps.into_iter().enumerate() {
        let path = format!("/steps/{index}");
        // A `together` step is a depth-1 control; `together::add` expands
        // it (and any depth-2 `together` inside its branches) with an
        // explicit fork and branch-tail join before `Dag::add` sees a leaf.
        if step
            .as_object()
            .is_some_and(|fields| fields.contains_key("together"))
        {
            together::add(&mut dag, at, step, &path)?;
        } else {
            dag.add(at, step, &path)?;
        }
    }
    if let Some(id) = dag.finish {
        if root.insert("finish".into(), Value::String(id)).is_some() {
            return Err(at.error("/finish", "finish declared twice"));
        }
    }
    root.insert("nodes".into(), Value::Object(dag.nodes));
    Ok(())
}

struct Dag {
    nodes: Fields,
    outputs: BTreeMap<String, String>,
    previous: Vec<String>,
    dependencies: BTreeMap<String, Vec<String>>,
    finish: Option<String>,
    scratch: String,
    rejoin: bool,
    edges: u32,
    edge_limit: u32,
}

impl Dag {
    fn new() -> Result<Self, &'static str> {
        let edge_limit = u32::try_from(MAX_GRAPH_EDGES).map_err(|_| "invalid edge limit")?;
        let mut previous = Vec::new();
        previous
            .try_reserve(MAX_GRAPH_NODES)
            .map_err(|_| "dependency allocation failed")?;
        Ok(Self {
            nodes: Fields::new(),
            outputs: BTreeMap::new(),
            previous,
            dependencies: BTreeMap::new(),
            finish: None,
            scratch: String::new(),
            rejoin: false,
            edges: 0,
            edge_limit,
        })
    }

    fn add(&mut self, at: &mut Source, step: Value, path: &str) -> Result<(), Error> {
        if iteration::applies(&step) {
            return iteration::add(self, at, step, path);
        }
        if self.nodes.len() >= MAX_GRAPH_NODES {
            return Err(at.error(path, "too many expanded steps"));
        }
        if self.finish.is_some() {
            return Err(at.error(path, "finish must be the last step"));
        }
        let Value::Object(mut fields) = step else {
            return Err(at.error(path, "expected a step mapping"));
        };
        let Some(Value::String(id)) = fields.remove("id") else {
            return Err(at.error(path, "step requires id"));
        };
        if !identifier(&id) || self.nodes.contains_key(&id) {
            return Err(at.error(path, "expected a unique identifier"));
        }
        if let Some(location) = at.0.get(path).copied() {
            at.0.insert(format!("/nodes/{}", pointer(&id)), location);
        }
        // Leaf steps only: a `together` key here means a nested control
        // escaped the `together::add` expansion, not a serial leaf.
        for key in [
            "next", "parallel", "select", "tiers", "for_each", "splice", "together", "choose",
        ] {
            if fields.contains_key(key) {
                return Err(at.error(path, "use needs to specify DAG edges"));
            }
        }
        policy::reject_unsupported(&fields).map_err(|e| at.error(path, e))?;
        let had_needs = fields.contains_key("needs");
        let rejoin = std::mem::take(&mut self.rejoin) && !had_needs;
        let needs = match fields.remove("needs") {
            None => self
                .previous
                .iter()
                .map(|name| Value::from(name.as_str()))
                .collect(),
            Some(Value::Array(values)) => values,
            Some(_) => return Err(at.error(path, "needs must be a list of earlier step ids")),
        };
        self.connect(&id, &needs)
            .map_err(|e| at.error(&format!("{path}/needs"), e))?;
        self.action(&id, &mut fields, had_needs)
            .map_err(|e| at.error(path, e))?;
        let policy = policy::take(&mut fields).map_err(|e| at.error(path, e))?;
        if rejoin {
            if fields.contains_key("join") {
                return Err(at.error(path, "join conflicts with the preceding on_error"));
            }
            fields.insert("join".into(), Value::from("any"));
        }
        self.previous.clear();
        self.previous
            .try_reserve(1)
            .map_err(|_| at.error(path, "dependency allocation failed"))?;
        self.previous.push(id.to_owned());
        self.nodes.insert(id, Value::Object(fields));
        if let Some(handler) = policy.handler {
            policy::attach(self, at, handler, path)?;
        }
        Ok(())
    }

    fn connect(&mut self, id: &str, needs: &[Value]) -> Result<(), &'static str> {
        iteration::check_join(&self.nodes, needs)?;
        let added = u32::try_from(needs.len()).map_err(|_| "too many edges")?;
        let total = self.edges.checked_add(added).ok_or("too many edges")?;
        if total > self.edge_limit {
            return Err("too many edges");
        }
        self.edges = total;
        let mut seen = BTreeSet::new();
        let mut dependencies = Vec::new();
        dependencies
            .try_reserve(needs.len())
            .map_err(|_| "dependency allocation failed")?;
        for source in needs {
            let name = source.as_str().ok_or("expected a step id")?;
            if !seen.insert(name) {
                return Err("duplicate dependency");
            }
            dependencies.push(name.to_owned());
            let parent_snapshot = self
                .nodes
                .get(name)
                .and_then(Value::as_object)
                .ok_or("dependency must refer to an earlier step")?
                .clone();
            let guarded = policy::guarded_for(self, &parent_snapshot);
            let parent = self
                .nodes
                .get_mut(name)
                .and_then(Value::as_object_mut)
                .ok_or("dependency must refer to an earlier step")?;
            let routes = parent
                .entry("parallel")
                .or_insert_with(|| Value::Array(Vec::new()));
            let routes = routes.as_array_mut().ok_or("invalid route")?;
            routes
                .try_reserve(1)
                .map_err(|_| "route allocation failed")?;
            routes.push(if guarded {
                policy::success_route(id)
            } else {
                Value::from(id)
            });
        }
        self.dependencies.insert(id.to_owned(), dependencies);
        Ok(())
    }

    fn bind_output(&mut self, output: String, id: &str) -> Result<(), &'static str> {
        if !identifier(&output) || self.outputs.contains_key(&output) {
            return Err("expected a unique output identifier");
        }
        self.outputs.insert(output, id.to_owned());
        Ok(())
    }

    fn ask(
        &mut self,
        id: &str,
        fields: &mut Fields,
        action: Value,
        had_needs: bool,
    ) -> Result<(), &'static str> {
        if !fields.is_empty() || had_needs {
            return Err("ask requires only question and output as a standalone action");
        }
        let (question, output) = ask::parse(action)?;
        self.bind_output(output, id)?;
        fields.insert("step".into(), Value::from("ask"));
        let mut config = Fields::new();
        config.insert("question".into(), Value::String(question));
        fields.insert("config".into(), Value::Object(config));
        Ok(())
    }

    fn action(
        &mut self,
        id: &str,
        fields: &mut Fields,
        had_needs: bool,
    ) -> Result<(), &'static str> {
        if let Some(ask) = fields.remove("ask") {
            return self.ask(id, fields, ask, had_needs);
        }
        let set = fields.remove("set");
        let finish = fields.remove("finish");
        if set.is_none() && finish.is_none() {
            return Ok(());
        }
        if !fields.is_empty() {
            return Err("set and finish must be standalone actions");
        }
        let expr = match (set, finish) {
            (Some(Value::Object(mut action)), None) if action.len() == 2 => {
                let Some(Value::String(output)) = action.remove("output") else {
                    return Err("set requires output");
                };
                let Some(Value::String(value)) = action.remove("value") else {
                    return Err("set requires an expression string");
                };
                let (value, producers) = references::resolve(&value, &self.outputs)?;
                self.check_dependencies(id, producers)?;
                self.bind_output(output, id)?;
                value
            }
            (None, Some(Value::Object(action))) if action.len() == 1 => {
                let name = action
                    .get("result")
                    .and_then(Value::as_str)
                    .ok_or("finish requires result")?;
                self.finish = Some(id.to_owned());
                let result = match name
                    .strip_prefix("$step.")
                    .or_else(|| name.strip_prefix('$'))
                {
                    Some(key) => key,
                    None => name,
                };
                let source = self.outputs.get(result).ok_or("unknown result")?;
                self.check_dependencies(id, BTreeSet::from([source.as_str()]))?;
                format!("nodes.{source}.output")
            }
            _ => return Err("invalid step action"),
        };
        fields.insert("step".into(), Value::from("noop"));
        fields.insert("config".into(), Value::String(format!("${{{{ {expr} }}}}")));
        Ok(())
    }
    fn check_dependencies(
        &self,
        id: &str,
        mut producers: BTreeSet<&str>,
    ) -> Result<(), &'static str> {
        if producers.is_empty() {
            return Ok(());
        }
        let capacity = self
            .nodes
            .len()
            .checked_add(1)
            .ok_or("too many expanded steps")?;
        let mut pending = Vec::new();
        pending
            .try_reserve(capacity)
            .map_err(|_| "dependency allocation failed")?;
        pending.push(id);
        let mut seen = BTreeSet::from([id]);
        for _ in 0..capacity {
            let Some(node) = pending.pop() else {
                break;
            };
            if node != id {
                producers.remove(node);
            }
            if producers.is_empty() {
                return Ok(());
            }
            let Some(parents) = self.dependencies.get(node) else {
                continue;
            };
            for parent in parents {
                if seen.insert(parent.as_str()) {
                    pending.push(parent.as_str());
                }
            }
        }
        Err("referenced producer must be a dependency")
    }
}

fn identifier(text: &str) -> bool {
    text.len() <= 128
        && text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
