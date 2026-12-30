use std::collections::BTreeMap;
use std::rc::Rc;

use futures_util::TryStreamExt;

use scarlett_flow::{
    CheckedGraph, Command, Event, Record, State, catch_up, check, limits, owed, replay,
};
use serde_json::Value;
use sqlx::{Error, PgPool, Row};

use super::{Active, ENGINE_VERSION, Partition, wire};
use crate::flow::steps::results;
use crate::flow::store::{self, codec, group, history, reconcile, shard, types};
use types::{Lease, StepKey};

const INVALID: &str = "invalid workflow recovery";

fn invalid() -> Error {
    Error::Protocol(INVALID.into())
}

fn corrupt(reason: &str) -> bool {
    reason.starts_with("codec ")
        || matches!(
            reason,
            INVALID
                | "missing graph"
                | "graph digest mismatch"
                | "record bounds"
                | "record gap"
                | "record overlap"
                | "extraneous record"
                | "log byte count mismatch"
                | "log byte overflow"
                | "record count mismatch"
                | "record count bounds"
        )
}

fn checked(bytes: &[u8]) -> Result<CheckedGraph, Error> {
    let graph = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let checked = check(graph).map_err(|_| invalid())?;
    if serde_json::to_vec(checked.graph()).map_err(|_| invalid())? != bytes {
        return Err(invalid());
    }
    Ok(checked)
}

fn start_context(bytes: &[u8]) -> Result<Value, Error> {
    let input = types::Record {
        origin: "host".into(),
        body: codec::unpack(bytes)?,
    };
    let Record::Host(Event::Started {
        context,
        execution: 0,
        entry: None,
        ..
    }) = wire::decode(&input).map_err(|_| invalid())?
    else {
        return Err(invalid());
    };
    let context = Rc::into_inner(context).ok_or_else(invalid)?;
    if !results::safe(&context) {
        return Err(invalid());
    }
    Ok(context)
}

struct Playback {
    state: State,
    records: usize,
    bytes: usize,
}

fn play(
    lease: &Lease,
    graph: &[u8],
    context: &Value,
    base: Option<State>,
    records: Vec<types::Record>,
) -> Result<Playback, Error> {
    let count = usize::try_from(lease.next_seq).map_err(|_| invalid())?;
    let offset = base.as_ref().map_or(0, State::record_count);
    if offset.checked_add(records.len()) != Some(count) {
        return Err(invalid());
    }
    let mut bytes = 0;
    let mut log = Vec::with_capacity(records.len());
    for stored in records {
        bytes += stored.body.len();
        let record = wire::decode(&stored).map_err(|_| invalid())?;
        match &record {
            Record::Host(
                Event::Started {
                    execution,
                    context: input,
                    ..
                }
                | Event::StartedWithCounts {
                    execution,
                    context: input,
                    ..
                },
            ) => {
                if offset != 0
                    || !log.is_empty()
                    || i32::try_from(*execution) != Ok(lease.execution)
                    || input.as_ref() != context
                {
                    return Err(invalid());
                }
            }
            _ if offset == 0 && log.is_empty() => return Err(invalid()),
            _ => {}
        }
        log.push(record);
    }
    let state = match base {
        Some(state) => catch_up(state, &log),
        None => replay(checked(graph)?, &log),
    }
    .map_err(|_| invalid())?;
    if state.record_count() != count || state.unverified().next().is_some() || state.finished() {
        return Err(invalid());
    }
    Ok(Playback {
        state,
        records: log.len(),
        bytes,
    })
}

async fn playback(
    pool: &PgPool,
    lease: &Lease,
    graph: &[u8],
    context: &Value,
    audit: bool,
) -> Result<Playback, Error> {
    let cold = store::recovery::load(pool, lease).await?;
    let Some(bytes) = cold.snapshot else {
        return play(lease, graph, context, None, cold.tail);
    };
    let restored = State::restore(checked(graph)?, &bytes);
    drop(bytes);
    let base = restored.ok().filter(|state| {
        i64::try_from(state.record_count()) == Ok(cold.next_seq)
            && state.unverified().next().is_none()
            && !state.finished()
    });
    let Some(base) = base else {
        drop(cold.tail);
        let all = history::tail(pool, lease, 0).await?;
        return play(lease, graph, context, None, all);
    };
    let resumed = play(lease, graph, context, Some(base), cold.tail)?;
    if audit {
        let all = history::tail(pool, lease, 0).await?;
        let full = play(lease, graph, context, None, all)?;
        if full.state.snapshot().map_err(|_| invalid())?
            != resumed.state.snapshot().map_err(|_| invalid())?
        {
            return Err(invalid());
        }
    }
    Ok(resumed)
}

async fn held(
    pool: &PgPool,
    lease: &Lease,
    state: &State,
) -> Result<BTreeMap<u32, (String, String)>, Error> {
    let rows = sqlx::query(
        "SELECT scope, shard, machine, sandbox_ref FROM (
             SELECT DISTINCT ON (scope) scope, shard, state, machine, sandbox_ref
             FROM flow.scope WHERE run_id = $1 AND execution = $2
             ORDER BY scope, instance DESC
         ) latest WHERE state = 'held'",
    )
    .bind(lease.run_id)
    .bind(lease.execution)
    .fetch_all(pool)
    .await?;
    let mut spaces = BTreeMap::new();
    for row in rows {
        let scope = u32::try_from(row.try_get::<i32, _>("scope")?).map_err(|_| invalid())?;
        let machine = row
            .try_get::<Option<String>, _>("machine")?
            .ok_or_else(invalid)?;
        let path = row
            .try_get::<Option<String>, _>("sandbox_ref")?
            .ok_or_else(invalid)?;
        if row.try_get::<i16, _>("shard")? != lease.shard
            || scope as usize >= state.live().graph().scopes.len()
            || machine.is_empty()
            || path.is_empty()
            || path.len() > 4096
        {
            return Err(invalid());
        }
        spaces.insert(scope, (machine, path));
    }
    Ok(spaces)
}

fn started(lease: &Lease, state: &State) -> Result<Vec<StepKey>, Error> {
    let mut keys = Vec::new();
    for command in owed(state) {
        if let Command::Start {
            firing, attempt, ..
        } = command
        {
            keys.push(StepKey {
                run_id: lease.run_id,
                execution: lease.execution,
                firing: i64::from(firing.get()),
                attempt: i32::try_from(attempt).map_err(|_| invalid())?,
            });
        }
    }
    Ok(keys)
}

pub(super) async fn prefetch_starts(
    pool: &PgPool,
    part: &mut Partition,
    ids: &[uuid::Uuid],
) -> Result<(), Error> {
    let mut rows = sqlx::query(
        "WITH fresh AS (
             SELECT r.graph_digest, r.project_id, array_agg(r.run_id ORDER BY r.run_id) AS runs,
                    array_agg(i.body ORDER BY r.run_id) AS inputs, s.slot
             FROM flow.run r JOIN flow.shard s USING (shard)
             JOIN flow.inbox i ON i.run_id=r.run_id AND i.shard=r.shard AND i.dedupe_key='start'
             WHERE r.run_id=ANY($1) AND r.shard=$2 AND r.engine_version=$3 AND s.engine_version=$3
               AND s.lease_no=$4 AND s.lease_owner=$5 AND s.lease_until>clock_timestamp()
               AND $3=ANY(s.versions) AND r.status='running' AND r.execution=0
               AND r.next_seq=0 AND r.log_bytes=0 AND i.applied_at IS NULL AND octet_length(i.body)<=$6
               AND NOT EXISTS (SELECT 1 FROM flow.record t WHERE t.run_id=r.run_id)
               AND NOT EXISTS (SELECT 1 FROM flow.snapshot n WHERE n.run_id=r.run_id)
               AND NOT EXISTS (SELECT 1 FROM flow.step w WHERE w.run_id=r.run_id)
               AND NOT EXISTS (SELECT 1 FROM flow.scope c WHERE c.run_id=r.run_id)
               AND NOT EXISTS (SELECT 1 FROM flow.timer t WHERE t.run_id=r.run_id)
             GROUP BY r.graph_digest, r.project_id, s.slot
         )
         SELECT f.*, g.body FROM fresh f JOIN flow.graph g ON g.digest=f.graph_digest
         WHERE octet_length(g.body)<=$6 AND sha256(g.body)=g.digest",
    )
    .bind(ids)
    .bind(part.lease.shard)
    .bind(ENGINE_VERSION)
    .bind(part.lease.lease_no)
    .bind(&part.lease.owner)
    .bind(limits::MAX_WORKFLOW_BYTES as i32)
    .fetch(pool);
    while let Some(row) = rows.try_next().await? {
        let project: String = row.try_get("project_id")?;
        if !valid_project(&project, row.try_get("slot")?) {
            continue;
        }
        let Ok(graph) = checked(row.try_get("body")?) else {
            continue;
        };
        let runs: Vec<uuid::Uuid> = row.try_get("runs")?;
        let inputs: Vec<Vec<u8>> = row.try_get("inputs")?;
        let digest: Vec<u8> = row.try_get("graph_digest")?;
        let graphs = std::iter::repeat_n(graph, runs.len());
        for ((run_id, input), graph) in runs.into_iter().zip(inputs).zip(graphs) {
            let Ok(context) = start_context(&input) else {
                continue;
            };
            let lease = Lease {
                run_id,
                shard: part.lease.shard,
                execution: 0,
                next_seq: 0,
                lease_no: part.lease.lease_no,
                owner: part.lease.owner.to_owned(),
                digest: digest.to_owned(),
                version: ENGINE_VERSION,
            };
            if part
                .cold
                .get(&run_id)
                .is_some_and(|expected| *expected != lease)
            {
                continue;
            }
            part.cold.remove(&run_id);
            part.active.insert(
                run_id,
                Active {
                    lease,
                    project: project.to_owned(),
                    context,
                    state: scarlett_flow::start(graph),
                    spaces: BTreeMap::new(),
                    records_since_snapshot: 0,
                    bytes_since_snapshot: 0,
                },
            );
        }
    }
    Ok(())
}

fn valid_project(project: &str, slot: i16) -> bool {
    !project.is_empty()
        && project.len() <= 256
        && !project.chars().any(char::is_control)
        && slot == shard::for_project(project)
}

pub(super) async fn load(
    pool: &PgPool,
    lease: Lease,
    audit: bool,
) -> Result<Option<Active>, Error> {
    if lease.shard < 64 || lease.version != ENGINE_VERSION {
        return Ok(None);
    }
    let recovered = async {
        if !(0..limits::MAX_EXECUTIONS as i32).contains(&lease.execution)
            || !(0..=limits::MAX_LOG_RECORDS as i64).contains(&lease.next_seq)
        {
            return Err(invalid());
        }
        let row = sqlx::query(
            "SELECT r.project_id, s.slot, g.body AS graph, i.body AS input
             FROM flow.run r JOIN flow.shard s USING (shard)
             JOIN flow.graph g ON g.digest = r.graph_digest
             JOIN flow.inbox i ON i.run_id = r.run_id AND i.shard = r.shard AND i.dedupe_key = 'start'
             WHERE r.run_id = $1 AND r.shard = $2 AND r.engine_version = $3 AND s.engine_version = $3
               AND r.graph_digest = $4 AND sha256(g.body) = $4
               AND octet_length(g.body) <= $5 AND octet_length(i.body) <= $5
               AND (i.applied_at IS NOT NULL) = (r.execution > 0 OR r.next_seq > 0)",
        )
        .bind(lease.run_id)
        .bind(lease.shard)
        .bind(lease.version)
        .bind(&lease.digest)
        .bind(limits::MAX_WORKFLOW_BYTES as i32)
        .fetch_optional(pool)
        .await?
        .ok_or_else(invalid)?;
        let project: String = row.try_get("project_id")?;
        if !valid_project(&project, row.try_get("slot")?) {
            return Err(invalid());
        }
        let context = start_context(row.try_get("input")?)?;
        let graph: &[u8] = row.try_get("graph")?;
        let played = playback(pool, &lease, graph, &context, audit).await?;
        let spaces = held(pool, &lease, &played.state).await?;
        let keys = started(&lease, &played.state)?;
        Ok((project, context, played, spaces, keys))
    }
    .await;
    let (project, context, played, spaces, keys) = match recovered {
        Ok(recovered) => recovered,
        Err(Error::Protocol(reason)) if corrupt(&reason) => {
            group::halt(pool, &lease, INVALID).await?;
            return Ok(None);
        }
        Err(Error::Protocol(reason))
            if matches!(
                reason.as_str(),
                "stale lease" | "stale shard lease" | "shard publication changed"
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    if !reconcile::owed(pool, &lease, &keys).await? {
        return Ok(None);
    }
    Ok(Some(Active {
        lease,
        project,
        context,
        spaces,
        state: played.state,
        records_since_snapshot: played.records,
        bytes_since_snapshot: played.bytes,
    }))
}
