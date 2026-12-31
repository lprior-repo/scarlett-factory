use super::protocol::{ErrorKind, Outcome, Status, Token};
use super::state::State;
use crate::expr::functions::truthy as expr_truthy;
use crate::graph::NodeId;
use crate::ids::FiringId;
use serde_json::{Map, Value};
use std::rc::Rc;

pub(super) struct Context<'a> {
    state: &'a State,
    node: NodeId,
    generation: u32,
    attempt: u32,
    tokens: &'a [Token],
    outcome: Option<&'a Outcome>,
}

impl Context<'_> {
    fn input(&self) -> Option<&Value> {
        self.tokens
            .first()
            .map(|token| token.payload.as_ref())
            .filter(|payload| !payload.is_null())
            .or_else(|| self.state.context.get("input"))
            .or_else(|| self.outcome.map(|outcome| outcome.output.as_ref()))
    }

    fn resolve(&self, name: &str) -> Value {
        match name {
            "run" | "context" => self.state.context.as_ref().to_owned(),
            "kv" => serde_json::json!(self.state.kv),
            "params" | "env" => self.state.context.get(name).cloned().unwrap_or(Value::Null),
            "input" | "token" => self.input().cloned().unwrap_or(Value::Null),
            "inputs" => Value::Array(
                self.tokens
                    .iter()
                    .map(|token| token.payload.as_ref().to_owned())
                    .collect(),
            ),
            "output" => self
                .outcome
                .map_or(Value::Null, |outcome| outcome.output.as_ref().to_owned()),
            "outcome" => self.outcome.map_or(Value::Null, outcome_value),
            "generation" => Value::from(self.generation),
            "attempt" => Value::from(self.attempt),
            "node" => Value::from(self.node.get()),
            "status" => self
                .outcome
                .map_or_else(
                    || pre_run_status(self.state, self.tokens),
                    |outcome| outcome.status,
                )
                .as_str()
                .into(),
            "scope_cancelled" => Value::Bool(scope_cancelled(self.state, self.node, self.tokens)),
            "item" => self
                .state
                .slots
                .get(self.node.as_usize())
                .and_then(|slot| {
                    slot.band
                        .and_then(|band| self.state.bands.get(band))
                        .and_then(|band| band.items.get(slot.copy))
                })
                .map_or(Value::Null, |value| value.as_ref().to_owned()),
            "index" => self
                .state
                .slots
                .get(self.node.as_usize())
                .map_or(Value::from(0), |slot| Value::from(slot.copy)),
            "nodes" => nodes_value(self.state),
            _ => Value::Null,
        }
    }

    fn project(&self, base: &str, field: &str) -> Option<Value> {
        let value = match base {
            "nodes" => return Some(node_result(self.state, field)),
            "kv" => self.state.kv.get(field),
            "run" | "context" => self.state.context.get(field),
            "params" | "env" => self
                .state
                .context
                .get(base)
                .and_then(|value| value.get(field)),
            "output" => self.outcome.and_then(|outcome| outcome.output.get(field)),
            "input" | "token" => self.input().and_then(|value| value.get(field)),
            _ => return None,
        };
        Some(value.cloned().unwrap_or(Value::Null))
    }
}

fn node_result(state: &State, name: &str) -> Value {
    let Some(node) = state.node_ids.get(name).copied() else {
        return Value::Null;
    };
    state
        .slots
        .get(node.as_usize())
        .and_then(|slot| slot.result.as_ref())
        .map_or(Value::Null, node_result_value)
}
fn node_result_value(result: &super::protocol::NodeResult) -> Value {
    serde_json::json!({"status": result.status.as_str(), "output": result.output, "generation": result.generation, "attempts": result.attempts})
}

fn nodes_value(state: &State) -> Value {
    let mut nodes = Map::new();
    for (index, slot) in state.slots.iter().enumerate() {
        if let Some(result) = &slot.result {
            let name = state
                .live
                .graph()
                .nodes
                .get(index)
                .map_or_else(|| index.to_string(), |node| node.name.to_string());
            nodes.insert(name, node_result_value(result));
        }
    }
    Value::Object(nodes)
}

pub(super) fn truthy(value: &Value) -> bool {
    expr_truthy(value)
}

pub(super) enum PrepareError {
    /// The node's `if` (condition) evaluated to an error.
    IfEval,
    /// Any other preparation failure.
    Other(ErrorKind),
}

pub(super) fn prepare(
    state: &State,
    node: NodeId,
    generation: u32,
    tokens: &[Token],
    attempt: u32,
) -> Result<Option<Rc<Value>>, ErrorKind> {
    prepare_firing(state, node, generation, tokens, attempt).map_err(|error| match error {
        PrepareError::IfEval => ErrorKind::Evaluation,
        PrepareError::Other(kind) => kind,
    })
}

pub(super) fn prepare_firing(
    state: &State,
    node: NodeId,
    generation: u32,
    tokens: &[Token],
    attempt: u32,
) -> Result<Option<Rc<Value>>, PrepareError> {
    let Some(definition) = state.live.graph().nodes.get(node.as_usize()) else {
        return Err(PrepareError::Other(ErrorKind::Evaluation));
    };
    let literal = match definition.config.as_ref() {
        Value::Object(settings) => settings.iter().all(|(key, value)| {
            definition.literal_setting(key) || !contains_expression(value)
        }),
        value => !contains_expression(value),
    };
    if definition.condition.is_none() && literal {
        return Ok(Some(Rc::clone(&definition.config)));
    }
    let context = inputs(state, node, generation, tokens, attempt);
    if let Some(condition) = definition.condition.as_deref() {
        if !truthy(&eval(state, condition, &context).map_err(|_| PrepareError::IfEval)?) {
            return Ok(None);
        }
    }
    if literal {
        return Ok(Some(Rc::clone(&definition.config)));
    }
    super::template::render(state, definition, &context)
        .map(|value| Some(Rc::new(value)))
        .map_err(PrepareError::Other)
}

pub(super) fn inputs<'a>(
    state: &'a State,
    node: NodeId,
    generation: u32,
    tokens: &'a [Token],
    attempt: u32,
) -> Context<'a> {
    Context {
        state,
        node,
        generation,
        attempt,
        tokens,
        outcome: None,
    }
}

pub(super) fn after<'a>(state: &'a State, id: FiringId) -> Result<Context<'a>, ErrorKind> {
    let firing = state.firing(id).ok_or(ErrorKind::UnknownFiring)?;
    let outcome = firing.outcome.as_ref().ok_or(ErrorKind::Evaluation)?;
    Ok(Context {
        state,
        node: firing.node,
        generation: firing.generation,
        attempt: firing.attempt,
        tokens: &firing.inputs,
        outcome: Some(outcome),
    })
}

pub(super) fn eval(state: &State, source: &str, context: &Context<'_>) -> Result<Value, ErrorKind> {
    state
        .live
        .programs()
        .get(source)
        .ok_or(ErrorKind::Evaluation)?
        .evaluate_projected(
            |name| context.resolve(name),
            |base, field| context.project(base, field),
        )
        .map_err(|_| ErrorKind::Evaluation)
}

fn outcome_value(outcome: &Outcome) -> Value {
    serde_json::json!({"status": outcome.status.as_str(), "output": outcome.output, "class": outcome.class, "kv": outcome.kv, "original": outcome.original})
}

fn scope_cancelled(state: &State, node: NodeId, tokens: &[Token]) -> bool {
    state
        .slots
        .get(node.as_usize())
        .is_some_and(|slot| slot.cancelled)
        || tokens.iter().any(|token| {
            state.firing(token.from).is_some_and(|firing| {
                firing.cancelled
                    || state
                        .slots
                        .get(firing.node.as_usize())
                        .is_some_and(|slot| slot.cancelled)
            })
        })
}

fn pre_run_status(state: &State, tokens: &[Token]) -> Status {
    let mut cancelled = false;
    let mut ran = false;
    for token in tokens {
        let Some(outcome) = state
            .firing(token.from)
            .and_then(|firing| firing.outcome.as_ref())
        else {
            continue;
        };
        if outcome.status.failed() {
            return Status::Failure;
        }
        cancelled |= outcome.status == Status::Cancelled;
        ran |= outcome.status.success();
    }
    if cancelled {
        Status::Cancelled
    } else if ran {
        Status::Success
    } else {
        Status::Skipped
    }
}

fn contains_expression(value: &Value) -> bool {
    match value {
        Value::String(source) => {
            source.contains("${{") || source.contains("}}") || source.contains("\\${")
        }
        Value::Array(values) => values.iter().any(contains_expression),
        Value::Object(values) => values.values().any(contains_expression),
        _ => false,
    }
}
