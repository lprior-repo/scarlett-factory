use super::{Builder, Exit, first_id, text};
use crate::limits::MAX_GRAPH_NODES;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fmt::Write;

impl Builder<'_> {
    pub(super) fn choose(
        &mut self,
        id: String,
        choose: Value,
        following: Option<&str>,
    ) -> Result<(), &'static str> {
        self.enter("control flow nested deeper than depth 2")?;
        let Value::Object(mut choose) = choose else {
            return Err("choose must be a mapping");
        };
        if choose.len() != 2 {
            return Err("choose requires only branches and otherwise");
        }
        let Some(Value::Array(branches)) = choose.remove("branches") else {
            return Err("choose requires branches list");
        };
        let Some(otherwise) = choose.remove("otherwise") else {
            return Err("choose requires otherwise step id");
        };
        if branches.is_empty() || branches.len() >= MAX_GRAPH_NODES {
            return Err("invalid branch count");
        }
        self.descend("/choose")?;
        let base: String = self.path.as_str().into();
        self.insert(id.as_str().into(), json!({"step":"noop"}))?;
        self.tails.clear();
        let mut arms = Vec::new();
        let mut exits = Vec::new();
        for (index, branch) in branches.into_iter().enumerate() {
            *self.path = text(format_args!("{base}/branches/{index}"))?;
            let (arm, exit) = self.arm(branch)?;
            arms.push(arm);
            exits.push(exit);
        }
        *self.path = text(format_args!("{base}/otherwise"))?;
        match otherwise {
            Value::String(fallback) => {
                if following != Some(fallback.as_str()) {
                    return Err("otherwise must name the immediately following step");
                }
                arms.push(json!({"to":fallback}));
                self.resume(exits);
            }
            Value::Object(mut fallback) => {
                let Some(Value::Array(steps)) = fallback.remove("steps") else {
                    return Err("otherwise requires a step id or a steps list");
                };
                if !fallback.is_empty() {
                    return Err("otherwise requires only steps");
                }
                arms.push(json!({"to":first_id(&steps)?}));
                let steps_path = text(format_args!("{base}/otherwise/steps"))?;
                exits.push(self.run_branch(steps, &steps_path)?);
                *self.path = text(format_args!("{base}/otherwise"))?;
                self.merge(&id, exits)?;
            }
            _ => return Err("otherwise requires a step id or a steps list"),
        }
        self.nodes
            .get_mut(&id)
            .and_then(Value::as_object_mut)
            .ok_or("missing decision node")?
            .insert("select".into(), Value::Array(arms));
        self.depth -= 1;
        Ok(())
    }

    fn arm(&mut self, branch: Value) -> Result<(Value, Exit), &'static str> {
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
        let first = first_id(&steps)?;
        let base: String = self.path.as_str().into();
        *self.path = text(format_args!("{base}/when"))?;
        let when = self.expression(&when)?;
        let steps_path = text(format_args!("{base}/steps"))?;
        let exit = self.run_branch(steps, &steps_path)?;
        Ok((json!({"to":first,"when":when}), exit))
    }

    fn resume(&mut self, exits: Vec<Exit>) {
        self.ended = false;
        for exit in exits.into_iter().filter(|exit| !exit.ended) {
            self.hidden.extend(exit.new.into_keys());
            self.tails.extend(exit.tails);
        }
        self.fan_in = !self.tails.is_empty();
    }

    fn merge(&mut self, decision: &str, mut exits: Vec<Exit>) -> Result<(), &'static str> {
        exits.retain(|exit| !exit.ended);
        self.tails.clear();
        self.fan_in = false;
        self.ended = exits.is_empty();
        for exit in &mut exits {
            self.tails.append(&mut exit.tails);
        }
        let Some(first) = exits.first() else {
            return Ok(());
        };
        let mut names: BTreeSet<&String> = first.new.keys().collect();
        let mut every: BTreeSet<&String> = first.new.keys().collect();
        for exit in &exits {
            names.extend(exit.new.keys());
            every.retain(|name| exit.new.contains_key(*name));
        }
        let mut merged = Vec::new();
        for name in names {
            let producers: Vec<&String> =
                exits.iter().filter_map(|exit| exit.new.get(name)).collect();
            merged.push((name, every.contains(name), producers));
        }
        self.insert(
            text(format_args!("{decision}__join"))?,
            json!({"step":"noop", "join":"any"}),
        )?;
        for (name, shared, producers) in merged {
            if !shared {
                self.hidden.insert(name.as_str().into());
                continue;
            }
            let producer: String = match producers.as_slice() {
                [only] => only.as_str().into(),
                _ => {
                    let id = text(format_args!("{decision}__{name}"))?;
                    let mut expression = String::new();
                    for (index, producer) in producers.iter().enumerate() {
                        let last = index + 1 == producers.len();
                        let lead = if last { "" } else { "default(" };
                        let tail = if last { "" } else { ", " };
                        write!(expression, "{lead}nodes.{producer}.output{tail}")
                            .map_err(|_| "text formatting failed")?;
                    }
                    for _ in 1..producers.len() {
                        expression.push(')');
                    }
                    let config = text(format_args!("${{{{ {expression} }}}}"))?;
                    let node: String = id.as_str().into();
                    self.insert(id, json!({"step":"noop", "config":config}))?;
                    node
                }
            };
            self.bind(name.as_str().into(), producer);
        }
        Ok(())
    }
}
