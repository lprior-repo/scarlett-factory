use scarlett_flow::{CheckedGraph, Command, Out, Record, State, apply, start};
use serde_json::{Value, json};
use sqlx::{Error, PgPool};
use uuid::Uuid;

use super::{api, wire::same_bytes};
use crate::flow::steps::workspace::scope_queue;

fn invalid() -> Error {
    Error::Protocol("invalid comparison history".into())
}

pub async fn compare_run(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: Option<i32>,
    source: &str,
) -> Result<Value, Error> {
    assert!(!project.is_empty());
    assert!(!source.is_empty());
    let candidate = api::definition(source)?;
    let history = api::read_log(pool, project, run, execution, false)
        .await?
        .ok_or(Error::RowNotFound)?;
    compare(history, candidate)
}

fn effect<'a>(state: &'a State, command: &Command) -> Option<(&'a str, &'a str, Option<u64>)> {
    assert!(!state.live().graph().nodes.is_empty());
    assert!(!state.live().graph().scopes.is_empty());
    let graph = state.live().graph();
    match command {
        Command::Admit {
            firing: Some(id), ..
        } => {
            let (node, _) = state.attempt(*id)?;
            let def = graph.nodes.get(node.as_usize())?;
            Some((&def.name, &def.kind, None))
        }
        Command::Start { node, .. } => {
            let def = graph.nodes.get(node.as_usize())?;
            Some((&def.name, &def.kind, def.timeout_ms))
        }
        Command::Acquire(scope) | Command::Release(scope) => {
            let queue = match scope_queue(graph, *scope) {
                Some(queue) => queue,
                None => "",
            };
            Some((&graph.scopes.get(scope.as_usize())?.name, queue, None))
        }
        _ => None,
    }
}

fn same_completions(
    original: &State,
    proposed: &State,
    completed: &mut usize,
    bytes: &mut Vec<u8>,
) -> Result<bool, Error> {
    let start = *completed;
    let mut trials = proposed.completions_from(start);
    for result in original.completions_from(start) {
        let Some(trial) = trials.next() else {
            return Ok(false);
        };
        let original_name = original
            .live()
            .graph()
            .nodes
            .get(result.0.as_usize())
            .map(|node| &node.name);
        let proposed_name = proposed
            .live()
            .graph()
            .nodes
            .get(trial.0.as_usize())
            .map(|node| &node.name);
        assert!(original_name.is_some());
        assert!(proposed_name.is_some());
        if !same_bytes(&result, &trial, bytes)? || original_name != proposed_name {
            return Ok(false);
        }
        *completed += 1;
    }
    Ok(trials.next().is_none())
}

fn compare(history: api::ExecutionLog, candidate: CheckedGraph) -> Result<Value, Error> {
    if history.records.is_empty() {
        return Err(invalid());
    }
    let mut original = start(history.graph);
    let mut proposed = start(candidate);
    let mut expected = Out::default();
    let mut actual = Out::default();
    let mut bytes = Vec::new();
    let mut first = None;
    let mut cursor = 0;
    let mut completed = 0;
    while cursor < history.records.len() {
        let Record::Host(event) = history.records.get(cursor).ok_or_else(invalid)? else {
            return Err(invalid());
        };
        if cursor != 0
            && matches!(
                event,
                scarlett_flow::Event::Started { .. }
                    | scarlett_flow::Event::StartedWithCounts { .. }
            )
        {
            return Err(invalid());
        }
        (original, expected) = apply(original, event.to_owned(), expected);
        let end = cursor + expected.records.len();
        let recorded = history.records.get(cursor..end).ok_or_else(invalid)?;
        if recorded.is_empty() {
            return Err(invalid());
        }
        for (saved, replayed) in recorded.iter().zip(&expected.records) {
            if !same_bytes(saved, replayed, &mut bytes)? {
                return Err(invalid());
            }
        }
        if first.is_none() {
            (proposed, actual) = apply(proposed, event.to_owned(), actual);
            for (offset, (saved, trial)) in recorded.iter().zip(&actual.records).enumerate() {
                if !same_bytes(saved, trial, &mut bytes)? {
                    first = Some((cursor + offset, "record"));
                    break;
                }
            }
            if first.is_none() && recorded.len() != actual.records.len() {
                first = Some((cursor + recorded.len().min(actual.records.len()), "record"));
            }
            if first.is_none()
                && (expected.commands.len() != actual.commands.len()
                    || !same_bytes(&expected.commands, &actual.commands, &mut bytes)?
                    || expected
                        .commands
                        .iter()
                        .any(|command| effect(&original, command) != effect(&proposed, command)))
            {
                first = Some((cursor, "command"));
            }
            if first.is_none()
                && (!same_completions(&original, &proposed, &mut completed, &mut bytes)?
                    || !original.held().eq(proposed.held()))
            {
                first = Some((cursor, "state"));
            }
            if first.is_none()
                && (original.status() != proposed.status()
                    || original.finished() != proposed.finished())
            {
                first = Some((cursor, "status"));
            }
        }
        cursor = end;
    }
    if original.record_count() != cursor
        || original.finished() == (history.status.as_deref() == Some("running"))
    {
        return Err(invalid());
    }
    if let Some(status) = history.status
        && original.finished()
        && json!(original.status()) != status
    {
        return Err(invalid());
    }
    Ok(json!({
        "execution": history.execution,
        "records": cursor,
        "finished": original.finished(),
        "matched": first.is_none(),
        "first_difference": first.map(|(index, kind)| json!({"record": index, "kind":kind}))
    }))
}
