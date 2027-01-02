use super::protocol::{ErrorKind, Outcome, Status, Token};
use super::state::State;
use crate::expr::functions::truthy as expr_truthy;
use crate::graph::NodeId;
use crate::ids::FiringId;
use crate::limits::MAX_GRAPH_NODES;
use serde_json::{Map, Value};
use std::rc::Rc;

pub(super) fn truthy(value: &Value) -> bool {
    expr_truthy(value)
}

pub(super) enum PrepareError {
    IfEval,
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
    let node_index = node.as_usize();
    assert!(state.slots.len() <= state.live.graph().nodes.len());
        let Some(definition) = state.live.graph().nodes.get(node_index) else {
            return Err(PrepareError::Other(ErrorKind::Evaluation));
        };
        let literal = match definition.config.as_ref() {
            Value::Object(settings) => settings
                .iter()
                .take(settings.len())
                .all(|(key, value)| definition.literal_setting(key) || !contains_expression(value)),
            config_value => !contains_expression(config_value),
        };
        if definition.condition.is_none() && literal {
            return Ok(Some(Rc::clone(&definition.config)));
        }
        let context = inputs(state, node, generation, tokens, attempt);
        let reevaluate = attempt == 1 || !state.rules.keeps_first_condition();
        if let Some(condition) = definition.condition.as_deref().filter(|_| reevaluate) {
            let evaluated = eval(state, condition, &context).map_err(|_| PrepareError::IfEval)?;
            if !truthy(&evaluated) {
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
    assert!(tokens.iter().all(|token| token.from.get() != 0 || token.sourceless_edge_for(node)));
    assert!(state.slots.len() <= state.live.graph().nodes.len());
    Context {
        state,
        node,
        generation,
        attempt,
        tokens,
        outcome: None,
    }
}

pub(super) fn settled<'a>(
    state: &'a State,
    node: NodeId,
    generation: u32,
    tokens: &'a [Token],
    outcome: &'a Outcome,
) -> Context<'a> {
    Context {
        state,
        node,
        generation,
        attempt: 1,
        tokens,
        outcome: Some(outcome),
    }
}

pub(super) fn after<'a>(state: &'a State, id: FiringId) -> Result<Context<'a>, ErrorKind> {
    let firing_count = state.firings.len();
    assert!(firing_count <= state.firings.capacity());
    assert!(state.live.graph().nodes.len() <= MAX_GRAPH_NODES);
    let result = match state.firing(id) {
        None => Err(ErrorKind::UnknownFiring),
        Some(firing) => match firing.outcome.as_ref() {
            None => Err(ErrorKind::Evaluation),
            Some(outcome) => Ok(Context {
                state,
                node: firing.node,
                generation: firing.generation,
                attempt: firing.attempt,
                tokens: &firing.inputs,
                outcome: Some(outcome),
            }),
        },
    };
    assert!(
        result.is_err()
            || result
                .as_ref()
                .is_ok_and(|context| context.outcome.is_some())
    );
    assert_eq!(state.firings.len(), firing_count);
    result
}

pub(super) fn eval(state: &State, source: &str, context: &Context<'_>) -> Result<Value, ErrorKind> {
    let token_count = context.tokens.len();
    assert!(state.slots.len() <= state.live.graph().nodes.len());
    let program = state.live.programs().get(source);
    assert!(program.is_none() || state.live.programs().contains_key(source));
    let result = program.map_or_else(
        || Err(ErrorKind::Evaluation),
        |loaded| {
            loaded
                .evaluate_ordered(
                    |name| context.resolve(name),
                    |base, field| context.project(base, field),
                    sort_order(state),
                )
                .map_err(|_| ErrorKind::Evaluation)
        },
    );
    assert!(result.is_err() || program.is_some());
    assert_eq!(context.tokens.len(), token_count);
    result
}

fn sort_order(state: &State) -> crate::expr::functions::SortOrder {
    if state.rules.sorts_exactly() {
        crate::expr::functions::SortOrder::Exact
    } else {
        crate::expr::functions::SortOrder::Legacy
    }
}

pub(super) struct Context<'a> {
    state: &'a State,
    node: NodeId,
    generation: u32,
    attempt: u32,
    tokens: &'a [Token],
    outcome: Option<&'a Outcome>,
}

impl Context<'_> {
    fn falls_back(&self, token: &Token) -> bool {
        token.payload.is_null()
            && (!self.state.rules.keeps_null_input()
                || self.state.is_run_entry_token(self.node, token))
    }

    fn input(&self) -> Option<&Value> {
        let token_count = self.tokens.len();
        assert!(self.state.slots.len() <= self.state.slots.capacity());
        let input = self
            .tokens
            .first()
            .filter(|token| !self.falls_back(token))
            .map(|token| token.payload.as_ref())
            .or_else(|| self.state.context.get("input"))
            .or_else(|| self.outcome.map(|outcome| outcome.output.as_ref()));
        assert_eq!(self.tokens.len(), token_count);
        assert!(
            input.is_none()
                || !self.tokens.is_empty()
                || self.state.context.get("input").is_some()
                || self.outcome.is_some()
        );
        input
    }

    fn resolve(&self, name: &str) -> Value {
        let node_index = self.node.as_usize();
        let slot_count = self.state.slots.len();
        let token_count = self.tokens.len();
        assert!(slot_count <= self.state.slots.capacity());
        let resolved = match name {
            "run" | "context" => self.state.context.as_ref().to_owned(),
            "kv" => serde_json::json!(self.state.kv),
            "params" | "env" => self
                .state
                .context
                .get(name)
                .map_or(Value::Null, |value| value.clone()),
            "input" | "token" => self.input().map_or(Value::Null, |value| value.clone()),
            "inputs" => Value::Array(
                self.tokens
                    .iter()
                    .take(self.tokens.len())
                    .filter(|token| !token.is_empty_fan())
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
            "item" => slot_item(self.state, node_index),
            "index" => slot_index(self.state, node_index),
            "nodes" => nodes_value(self.state),
            _ => Value::Null,
        };
        assert!(self.state.slots.get(node_index).is_none() || node_index < slot_count);
        assert_eq!(self.tokens.len(), token_count);
        resolved
    }

    fn project(&self, base: &str, field: &str) -> Option<Value> {
        let slot_count = self.state.slots.len();
        let token_count = self.tokens.len();
        assert!(slot_count <= self.state.slots.capacity());
        let projected = match base {
            "nodes" => Some(node_result(self.state, field)),
            "kv" => Some(
                self.state
                    .kv
                    .get(field)
                    .map_or(Value::Null, |value| value.clone()),
            ),
            "run" | "context" => Some(
                self.state
                    .context
                    .get(field)
                    .map_or(Value::Null, |value| value.clone()),
            ),
            "params" | "env" => Some(
                self.state
                    .context
                    .get(base)
                    .and_then(|value| value.get(field))
                    .map_or(Value::Null, |value| value.clone()),
            ),
            "output" => Some(
                self.outcome
                    .and_then(|outcome| outcome.output.get(field))
                    .map_or(Value::Null, |value| value.clone()),
            ),
            "input" | "token" => Some(
                self.input()
                    .and_then(|value| value.get(field))
                    .map_or(Value::Null, |value| value.clone()),
            ),
            _ => None,
        };
        assert!(
            self.state.slots.get(self.node.as_usize()).is_none()
                || self.node.as_usize() < slot_count
        );
        assert_eq!(self.tokens.len(), token_count);
        projected
    }
}

fn slot_item(state: &State, node_index: usize) -> Value {
    let slot_count = state.slots.len();
    let band_count = state.bands.len();
    assert!(slot_count <= state.slots.capacity());
    assert!(band_count <= state.bands.capacity());
    let item = state
        .slots
        .get(node_index)
        .and_then(|slot| {
            let copy = slot.copy;
            slot.band
                .and_then(|band| state.bands.get(band))
                .and_then(|band| band.items.get(copy))
        })
        .map_or(Value::Null, |item| item.as_ref().to_owned());
    assert!(state.slots.get(node_index).is_none() || node_index < slot_count);
    assert_eq!(state.slots.len(), slot_count);
    item
}

fn slot_index(state: &State, node_index: usize) -> Value {
    let slot_count = state.slots.len();
    assert!(slot_count <= state.slots.capacity());
    assert!(state.live.graph().nodes.len() <= MAX_GRAPH_NODES);
    let index = state
        .slots
        .get(node_index)
        .map_or(Value::from(0), |slot| Value::from(slot.copy));
    assert!(state.slots.get(node_index).is_none() || node_index < slot_count);
    assert_eq!(state.slots.len(), slot_count);
    index
}

fn node_result(state: &State, name: &str) -> Value {
    let slot_count = state.slots.len();
    assert!(slot_count <= state.slots.capacity());
    assert!(state.live.graph().nodes.len() <= MAX_GRAPH_NODES);
    let result = state
        .node_ids
        .get(name)
        .copied()
        .and_then(|node| state.slots.get(node.as_usize()))
        .and_then(|slot| slot.result.as_ref());
    assert!(result.is_none() || state.node_ids.contains_key(name));
    assert_eq!(state.slots.len(), slot_count);
    result.map_or(Value::Null, node_result_value)
}

fn node_result_value(result: &super::protocol::NodeResult) -> Value {
    assert!(!result.status.as_str().is_empty());
    serde_json::json!({"status": result.status.as_str(), "output": result.output, "generation": result.generation, "attempts": result.attempts})
}

fn nodes_value(state: &State) -> Value {
    let slot_limit = state.slots.len();
    assert!(slot_limit <= state.slots.capacity());
    assert!(state.live.graph().nodes.len() <= MAX_GRAPH_NODES);
    let mut nodes = Map::new();
    let mut processed = 0usize;
    for (index, slot) in state.slots.iter().enumerate().take(slot_limit) {
        assert!(index < slot_limit);
        if let Some(result) = &slot.result {
            let name = state
                .live
                .graph()
                .nodes
                .get(index)
                .map_or_else(|| index.to_string(), |node| node.name.to_string());
            nodes.insert(name, node_result_value(result));
        }
        processed = processed.saturating_add(1);
    }
    assert_eq!(processed, slot_limit);
    assert!(nodes.len() <= processed);
    Value::Object(nodes)
}

fn outcome_value(outcome: &Outcome) -> Value {
    assert!(!outcome.status.as_str().is_empty());
    assert!(
        outcome.original.is_none()
            || outcome
                .original
                .as_ref()
                .is_some_and(|original| !original.status.as_str().is_empty())
    );
    serde_json::json!({"status": outcome.status.as_str(), "output": outcome.output, "class": outcome.class, "kv": outcome.kv, "original": outcome.original})
}

fn scope_cancelled(state: &State, node: NodeId, tokens: &[Token]) -> bool {
    let token_limit = tokens.len();
    let slot_count = state.slots.len();
    assert!(slot_count <= state.live.graph().nodes.len());
    let slot_cancelled = state
        .slots
        .get(node.as_usize())
        .is_some_and(|slot| slot.cancelled);
    let token_cancelled = tokens.iter().take(token_limit).any(|token| {
        state.firing(token.from).is_some_and(|firing| {
            firing.cancelled
                || state
                    .slots
                    .get(firing.node.as_usize())
                    .is_some_and(|slot| slot.cancelled)
        })
    });
    let cancelled = slot_cancelled || token_cancelled;
    assert!(cancelled || !slot_cancelled || !token_cancelled);
    assert_eq!(tokens.len(), token_limit);
    cancelled
}

fn pre_run_status(state: &State, tokens: &[Token]) -> Status {
    let token_limit = tokens.len();
    assert!(state.slots.len() <= state.live.graph().nodes.len());
    let mut cancelled = false;
    let mut ran = false;
    let mut processed = 0usize;
    let mut failure = None;
    for token in tokens.iter().take(token_limit) {
        processed = processed.saturating_add(1);
        let Some(outcome) = state
            .firing(token.from)
            .and_then(|firing| firing.outcome.as_ref())
        else {
            continue;
        };
        if outcome.status.failed() {
            failure = Some(Status::Failure);
            break;
        }
        cancelled = cancelled || outcome.status == Status::Cancelled;
        ran = ran || outcome.status.success();
    }
    let status = match failure {
        Some(failure_status) => failure_status,
        None => {
            if cancelled {
                Status::Cancelled
            } else if ran {
                Status::Success
            } else {
                Status::Skipped
            }
        }
    };
    assert!(processed <= token_limit);
    assert!(failure.is_some() || processed == token_limit);
    assert!(failure.is_none() || processed > 0);
    status
}

fn contains_expression(value: &Value) -> bool {
    let visit_limit = value.to_string().len().saturating_add(1);
    assert!(visit_limit > 0);
    assert!(
        value.is_null()
            || value.is_boolean()
            || value.is_number()
            || value.is_string()
            || value.is_array()
            || value.is_object()
    );
    let mut stack = vec![value];
    let mut visited = 0usize;
    let mut found = false;
    for _ in 0..visit_limit {
        let Some(current) = stack.pop() else {
            break;
        };
        visited = visited.saturating_add(1);
        match current {
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
            Value::String(source) => {
                if source.contains("${{") || source.contains("}}") || source.contains("\\${") {
                    found = true;
                    break;
                }
            }
            Value::Array(values) => stack.extend(values.iter().take(values.len())),
            Value::Object(values) => stack.extend(values.values().take(values.len())),
        }
    }
    assert!(visited <= visit_limit);
    assert!(found || stack.is_empty());
    found
}
