use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::graph::{Edge, EdgeId, Group, NodeId, Rule, Tier};
use crate::limits::MAX_GRAPH_EDGES;

pub(crate) fn parse(
    from: NodeId,
    fields: &Map<String, Value>,
    ids: &BTreeMap<String, NodeId>,
    edges: &mut Vec<Edge>,
) -> Result<Vec<Group>, String> {
    assert!(edges.len() <= MAX_GRAPH_EDGES);
    let mut routes = ["next", "select", "tiers", "parallel"]
        .into_iter()
        .filter_map(|key| fields.get(key).map(|value| (key, value)));
    let error = fallthrough(fields, false)?;
    let Some((key, value)) = routes.next() else {
        return if error {
            Err("fallthrough requires a route".to_owned())
        } else {
            Ok(Vec::new())
        };
    };
    if let Some((other, _)) = routes.next() {
        return Err(format!("conflicting route keys: {key} and {other}"));
    }
    let mut builder = Builder { from, ids, edges };
    match key {
        "next" => Ok(vec![builder.single(value, error)?]),
        "select" => Ok(vec![builder.select(value, error)?]),
        "tiers" => Ok(vec![builder.tiers(value, error)?]),
        "parallel" => {
            let branches = builder.list(value, "parallel")?;
            let mut groups = Vec::with_capacity(branches.len());
            for branch in branches {
                let group = match branch {
                    Value::Object(fields) if fields.contains_key("select") => {
                        reject_unknown(fields, &["select", "fallthrough"])?;
                        let select_value = fields
                            .get("select")
                            .ok_or_else(|| "select route is missing".to_owned())?;
                        builder.select(select_value, fallthrough(fields, error)?)?
                    }
                    Value::Object(fields) if !fields.contains_key("to") => {
                        builder.choice(fields, error)?
                    }
                    _ => builder.single(branch, error)?,
                };
                groups.push(group);
            }
            Ok(groups)
        }
        _ => Err("unknown route type".to_owned()),
    }
}

struct Builder<'a> {
    from: NodeId,
    ids: &'a BTreeMap<String, NodeId>,
    edges: &'a mut Vec<Edge>,
}

impl Builder<'_> {
    fn list<'a>(&self, value: &'a Value, key: &str) -> Result<&'a [Value], String> {
        let items = value
            .as_array()
            .filter(|items| !items.is_empty())
            .ok_or_else(|| format!("{key} must be a nonempty list"))?;
        if items.len() > MAX_GRAPH_EDGES.saturating_sub(self.edges.len()) {
            return Err("edge limit exceeded".to_owned());
        }
        Ok(items)
    }

    fn single(&mut self, value: &Value, fallthrough_error: bool) -> Result<Group, String> {
        if self.edges.len() >= MAX_GRAPH_EDGES {
            return Err("edge limit exceeded".into());
        }
        let edge = match value {
            Value::String(name) => self.edge(name)?,
            _ => self.arm(value)?,
        };
        let id = edge.id;
        self.edges.push(edge);
        let mut group = Group::first(vec![id]);
        group.fallthrough_error = fallthrough_error;
        Ok(group)
    }

    fn select(&mut self, value: &Value, error: bool) -> Result<Group, String> {
        match value {
            Value::Array(_) => self.first(value, error),
            Value::Object(fields) => self.choice(fields, error),
            _ => Err("select must be a list or mapping".to_owned()),
        }
    }

    fn choice(&mut self, fields: &Map<String, Value>, error: bool) -> Result<Group, String> {
        reject_unknown(fields, &["policy", "arms", "tiers", "fallthrough"])?;
        if fields.is_empty() {
            return Err("select requires arms or tiers".into());
        }
        let resolved_error = fallthrough(fields, error)?;
        let policy = match fields.get("policy") {
            None => None,
            Some(Value::String(name)) if name == "first" || name == "tiers" => Some(name.as_str()),
            _ => return Err("select policy must be first or tiers".to_owned()),
        };
        match (fields.get("arms"), fields.get("tiers"), policy) {
            (Some(arms), None, None | Some("first")) => self.first(arms, resolved_error),
            (None, Some(tiers), None | Some("tiers")) => self.tiers(tiers, resolved_error),
            _ => Err("select requires exactly one of arms (first) or tiers (tiers)".to_owned()),
        }
    }

    fn first(&mut self, arms: &Value, fallthrough_error: bool) -> Result<Group, String> {
        assert!(self.edges.len() <= MAX_GRAPH_EDGES);
        let tier = self.tier(arms, Rule::First, true)?;
        Ok(Group {
            tiers: vec![tier],
            fallthrough_error,
        })
    }

    fn tiers(&mut self, value: &Value, fallthrough_error: bool) -> Result<Group, String> {
        let items = self.list(value, "tiers")?;
        let mut tiers = Vec::with_capacity(items.len());
        for (index, item) in items.iter().enumerate() {
            let fields = item
                .as_object()
                .ok_or_else(|| "tier must be a mapping".to_owned())?;
            if fields.is_empty() {
                return Err("tier requires arms".to_owned());
            }
            reject_unknown(fields, &["rule", "arms"])?;
            let rule = match fields.get("rule").and_then(Value::as_str) {
                Some("first") => Rule::First,
                Some("highest_weight") => Rule::HighestWeight,
                Some("lowest_rank") => Rule::LowestRank,
                Some("weighted_random") => Rule::WeightedRandom,
                _ => return Err("tier requires a valid rule".to_owned()),
            };
            let arms = fields
                .get("arms")
                .ok_or("tier requires arms")?;
            tiers.push(self.tier(arms, rule, index + 1 == items.len())?);
        }
        Ok(Group {
            tiers,
            fallthrough_error,
        })
    }

    fn tier(&mut self, value: &Value, rule: Rule, last: bool) -> Result<Tier, String> {
        let arms = self.list(value, "arms")?;
        let mut edges = Vec::with_capacity(arms.len());
        for (index, value) in arms.iter().enumerate() {
            let edge = self.arm(value)?;
            if rule == Rule::First && edge.when.is_none() && (!last || index + 1 != arms.len()) {
                return Err(
                    "first policy fallback must be the last arm of the last tier".to_owned(),
                );
            }
            edges.push(edge.id);
            self.edges.push(edge);
        }
        Ok(Tier { rule, edges })
    }

    fn edge(&self, name: &str) -> Result<Edge, String> {
        assert!(self.edges.len() <= MAX_GRAPH_EDGES);
        if self.edges.len() >= MAX_GRAPH_EDGES {
            return Err("edge limit exceeded".to_owned());
        }
        let to = self
            .ids
            .get(name)
            .ok_or_else(|| format!("unknown route target: {name}"))?;
        let index =
            u32::try_from(self.edges.len()).map_err(|_| "edge limit exceeded".to_owned())?;
        Ok(Edge::new(EdgeId::new(index), self.from, *to))
    }

    fn arm(&self, value: &Value) -> Result<Edge, String> {
        let fields = value
            .as_object()
            .ok_or_else(|| "route arm must be a mapping".to_owned())?;
        reject_unknown(
            fields,
            &["to", "when", "map", "back", "restart", "weight", "rank"],
        )?;
        if self.edges.len() >= MAX_GRAPH_EDGES {
            return Err("edge limit exceeded".into());
        }
        let name = fields
            .get("to")
            .and_then(Value::as_str)
            .ok_or_else(|| "arm requires string to".to_owned())?;
        let mut edge = self.edge(name)?;
        edge.when = expression(fields, "when")?;
        edge.map = expression(fields, "map")?;
        edge.back = flag(fields, "back")?;
        edge.restart = flag(fields, "restart")?;
        if let Some(weight) = fields.get("weight") {
            edge.weight = weight
                .as_u64()
                .and_then(|weight| u32::try_from(weight).ok())
                .ok_or_else(|| "weight must be a nonnegative 32-bit integer".to_owned())?;
        }
        edge.rank = match fields.get("rank") {
            Some(Value::Number(n)) if n.is_i64() => Some(n.to_string()),
            Some(Value::String(_)) => expression(fields, "rank")?,
            Some(_) => return Err("rank must be a signed 64-bit integer or expression".to_owned()),
            None => None,
        };
        Ok(edge)
    }
}

fn reject_unknown(fields: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    if let Some(key) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unrecognized route field: {key}"));
    }
    Ok(())
}

fn fallthrough(fields: &Map<String, Value>, inherited: bool) -> Result<bool, String> {
    match fields.get("fallthrough") {
        None => Ok(inherited),
        Some(_) if inherited => Err("conflicting fallthrough settings".to_owned()),
        Some(Value::String(value)) if value == "error" => Ok(true),
        _ => Err("fallthrough must be error".to_owned()),
    }
}

fn flag(fields: &Map<String, Value>, key: &str) -> Result<bool, String> {
    match fields.get(key) {
        None => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        _ => Err(format!("{key} must be boolean")),
    }
}

fn expression(fields: &Map<String, Value>, key: &str) -> Result<Option<String>, String> {
    let source = match fields.get(key) {
        None => return Ok(None),
        Some(Value::Bool(value)) => return Ok(Some(value.to_string())),
        Some(Value::String(value)) => value.trim(),
        _ => return Err(format!("{key} must be an expression")),
    };
    let trimmed = match source.strip_prefix("${{") {
        Some(inner) => inner
            .strip_suffix("}}")
            .ok_or_else(|| format!("unterminated {key} expression"))?
            .trim(),
        None => source,
    };
    if trimmed.is_empty() || trimmed.starts_with("${{") {
        return Err(format!("invalid {key} expression"));
    }
    Ok(Some(trimmed.to_owned()))
}
