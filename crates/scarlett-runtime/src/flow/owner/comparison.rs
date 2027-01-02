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
    let candidate = api::definition(source)?;
    let history = api::read_log(pool, project, run, execution, false)
        .await?
        .ok_or(Error::RowNotFound)?;
    compare(history, candidate)
}

pub async fn replay_run(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: Option<i32>,
) -> Result<Value, Error> {
    let history = api::read_log(pool, project, run, execution, false)
        .await?
        .ok_or(Error::RowNotFound)?;
    let records = history.records.len();
    let state = api::replay(history.graph, &history.records)?;
    let finished = state.finished();
    let status = finished.then(|| state.status());
    if let Some(recorded) = history.status.as_deref() {
        let active = matches!(recorded, "running" | "waiting-budget");
        if finished == active || (finished && json!(status) != recorded) {
            return Err(invalid());
        }
    }
    Ok(json!({
        "execution": history.execution,
        "records": records,
        "finished": finished,
        "status": status,
    }))
}

pub async fn replay_with_decisions(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    execution: Option<i32>,
    decisions: Vec<Vec<scarlett_flow::engine::Choice>>,
) -> Result<Value, Error> {
    let history = api::read_log(pool, project, run, execution, false)
        .await?
        .ok_or(Error::RowNotFound)?;
    let mut decisions = decisions.into_iter();
    let mut missing = false;
    let replay = scarlett_flow::replay::replay_alternative(history.graph, &history.records, |_| {
        match decisions.next() {
            Some(choices) => Some(choices),
            None => { missing = true; None }
        }
    }).map_err(|_| invalid())?;
    if missing || decisions.next().is_some() {
        return Err(invalid());
    }
    Ok(json!({
        "execution": history.execution,
        "records": history.records.len(),
        "finished": replay.state.finished(),
        "status": replay.state.finished().then(|| replay.state.status()),
        "commands": replay.commands.len(),
    }))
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

struct Trial {
    proposed: State,
    actual: Out,
    first: Option<(usize, &'static str)>,
}

fn replay_original(
    history: &api::ExecutionLog,
    mut original: State,
    mut expected: Out,
    bytes: &mut Vec<u8>,
    cursor: usize,
) -> Result<(State, Out, usize), Error> {
    let Record::Host(event) = history.records.get(cursor).ok_or_else(invalid)? else {
        return Err(invalid());
    };
    if cursor != 0 && event.is_start() {
        return Err(invalid());
    }
    (original, expected) = apply(original, event.to_owned(), expected);
    let end = cursor + expected.records.len();
    let recorded = history.records.get(cursor..end).ok_or_else(invalid)?;
    if recorded.is_empty() {
        return Err(invalid());
    }
    for (saved, replayed) in recorded.iter().zip(&expected.records) {
        if !same_bytes(saved, replayed, bytes)? {
            return Err(invalid());
        }
    }
    Ok((original, expected, end))
}

fn compare_trial(
    history: &api::ExecutionLog,
    original: &State,
    expected: &Out,
    mut trial: Trial,
    bytes: &mut Vec<u8>,
    completed: &mut usize,
    cursor: usize,
    end: usize,
) -> Result<Trial, Error> {
    if trial.first.is_some() {
        return Ok(trial);
    }
    let Record::Host(event) = history.records.get(cursor).ok_or_else(invalid)? else {
        return Err(invalid());
    };
    (trial.proposed, trial.actual) = apply(trial.proposed, event.to_owned(), trial.actual);
    let recorded = history.records.get(cursor..end).ok_or_else(invalid)?;
    for (offset, (saved, saved_trial)) in recorded.iter().zip(&trial.actual.records).enumerate() {
        if !same_bytes(saved, saved_trial, bytes)? {
            trial.first = Some((cursor + offset, "record"));
            return Ok(trial);
        }
    }
    if recorded.len() != trial.actual.records.len() {
        trial.first = Some((
            cursor + recorded.len().min(trial.actual.records.len()),
            "record",
        ));
        return Ok(trial);
    }
    if expected.commands.len() != trial.actual.commands.len()
        || !same_bytes(&expected.commands, &trial.actual.commands, bytes)?
        || expected
            .commands
            .iter()
            .any(|command| effect(original, command) != effect(&trial.proposed, command))
    {
        trial.first = Some((cursor, "command"));
        return Ok(trial);
    }
    if !same_completions(original, &trial.proposed, completed, bytes)?
        || !original.held().eq(trial.proposed.held())
    {
        trial.first = Some((cursor, "state"));
        return Ok(trial);
    }
    if original.status() != trial.proposed.status()
        || original.finished() != trial.proposed.finished()
    {
        trial.first = Some((cursor, "status"));
    }
    Ok(trial)
}

fn compare(history: api::ExecutionLog, candidate: CheckedGraph) -> Result<Value, Error> {
    if history.records.is_empty() {
        return Err(invalid());
    }
    let execution = history.execution;
    let status = history.status.as_deref();
    let mut original = start(history.graph.clone());
    let mut expected = Out::default();
    let mut trial = Trial {
        proposed: start(candidate),
        actual: Out::default(),
        first: None,
    };
    let mut bytes = Vec::new();
    let mut completed = 0;
    let mut cursor = 0;
    for index in 0..history.records.len() {
        if index < cursor {
            continue;
        }
        let end;
        (original, expected, end) =
            replay_original(&history, original, expected, &mut bytes, index)?;
        trial = compare_trial(
            &history,
            &original,
            &expected,
            trial,
            &mut bytes,
            &mut completed,
            index,
            end,
        )?;
        cursor = end;
    }
    if original.record_count() != cursor || original.finished() == matches!(status, Some("running" | "waiting-budget")) {
        return Err(invalid());
    }
    if let Some(status) = status
        && original.finished()
        && json!(original.status()) != status
    {
        return Err(invalid());
    }
    Ok(json!({
        "execution": execution,
        "records": cursor,
        "finished": original.finished(),
        "matched": trial.first.is_none(),
        "first_difference": trial.first.map(|(index, kind)| json!({"record": index, "kind":kind}))
    }))
}
