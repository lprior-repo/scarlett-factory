use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use futures_util::TryStreamExt;
use scarlett_flow::graph::Graph;
use scarlett_flow::{
    CheckedGraph, Command, Event, Record, State, catch_up, check, limits, owed, replay,
};
use serde_json::Value;
use sqlx::{Error, PgPool, Row};

use super::{Active, ENGINE_VERSION, Partition, wire};
use crate::flow::steps::results;
use crate::flow::store::{self, codec, group, history, reconcile, shard, types};
use types::{Lease, StepKey};
use uuid::Uuid;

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
    let graph = serde_json::from_slice::<Graph>(bytes).map_err(|_| invalid())?;
    let checked = check(graph).map_err(|_| invalid())?;
    let canonical = serde_json::to_vec(checked.graph()).map_err(|_| invalid())?;
    if canonical != bytes {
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
        execution,
        entry,
        ..
    }) = wire::decode(&input).map_err(|_| invalid())?
    else {
        return Err(invalid());
    };
    if execution != 0 || entry.is_some() {
        return Err(invalid());
    }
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

fn validate_playback_shape(state: &State, count: usize) -> Result<(), Error> {
    if count > limits::MAX_LOG_RECORDS
        || state.record_count() != count
        || state.unverified().next().is_some()
        || state.finished()
    {
        return Err(invalid());
    }
    Ok(())
}

fn validate_start_record(
    offset: usize,
    log_len: usize,
    lease: &Lease,
    execution: u32,
    input: &Rc<Value>,
    context: &Value,
) -> Result<(), Error> {
    if offset != 0
        || log_len != 0
        || i32::try_from(execution) != Ok(lease.execution)
        || input.as_ref() != context
    {
        return Err(invalid());
    }
    Ok(())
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
    if count > limits::MAX_LOG_RECORDS || offset.checked_add(records.len()) != Some(count) {
        return Err(invalid());
    }
    let records_len = records.len();
    let mut bytes = 0usize;
    let mut log = Vec::with_capacity(records_len);
    let mut index = 0usize;
    while index < records_len {
        let stored = records.get(index).ok_or_else(invalid)?;
        bytes = bytes.checked_add(stored.body.len()).ok_or_else(invalid)?;
        if bytes > limits::MAX_LOG_BYTES {
            return Err(invalid());
        }
        let record = wire::decode(stored).map_err(|_| invalid())?;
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
                validate_start_record(offset, log.len(), lease, *execution, input, context)?;
            }
            _ if offset == 0 && log.is_empty() => return Err(invalid()),
            _ => {}
        }
        log.push(record);
        index = index.checked_add(1).ok_or_else(invalid)?;
    }
    let state = match base {
        Some(state) => catch_up(state, &log),
        None => replay(checked(graph)?, &log),
    }
    .map_err(|_| invalid())?;
    validate_playback_shape(&state, count)?;
    Ok(Playback {
        state,
        records: log.len(),
        bytes,
    })
}

fn base_state_is_valid(state: &State, next_seq: i64) -> bool {
    if state.record_count() > limits::MAX_LOG_RECORDS
        || i64::try_from(state.record_count()) != Ok(next_seq)
        || state.unverified().next().is_some()
        || state.finished()
    {
        return false;
    }
    true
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
    let base = restored
        .ok()
        .filter(|state| base_state_is_valid(state, cold.next_seq));
    let Some(base) = base else {
        drop(cold.tail);
        let all = history::tail(pool, lease, 0).await?;
        return play(lease, graph, context, None, all);
    };
    let resumed = play(lease, graph, context, Some(base), cold.tail)?;
    if audit {
        let all = history::tail(pool, lease, 0).await?;
        let full = play(lease, graph, context, None, all)?;
        let full_snapshot = full.state.snapshot().map_err(|_| invalid())?;
        let resumed_snapshot = resumed.state.snapshot().map_err(|_| invalid())?;
        let prefix_records = usize::try_from(cold.next_seq).map_err(|_| invalid())?;
        if full_snapshot != resumed_snapshot
            || resumed.records.checked_add(prefix_records) != Some(full.records)
            || resumed.bytes > full.bytes
        {
            return Err(invalid());
        }
    }
    Ok(resumed)
}

fn validate_held_row(
    scope: u32,
    shard: i16,
    machine: &str,
    path: &str,
    scopes_len: usize,
    lease_shard: i16,
) -> Result<(), Error> {
    let Ok(scope_index) = usize::try_from(scope) else {
        return Err(invalid());
    };
    if shard != lease_shard
        || scope_index >= scopes_len
        || machine.is_empty()
        || path.is_empty()
        || path.len() > 4096
    {
        return Err(invalid());
    }
    Ok(())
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
    let row_count = rows.len();
    let scopes_len = state.live().graph().scopes.len();
    let mut spaces = BTreeMap::new();
    let mut index = 0usize;
    while index < row_count {
        let row = rows.get(index).ok_or_else(invalid)?;
        let scope = u32::try_from(row.try_get::<i32, _>("scope")?).map_err(|_| invalid())?;
        let shard = row.try_get::<i16, _>("shard")?;
        let machine = row
            .try_get::<Option<String>, _>("machine")?
            .ok_or_else(invalid)?;
        let path = row
            .try_get::<Option<String>, _>("sandbox_ref")?
            .ok_or_else(invalid)?;
        validate_held_row(scope, shard, &machine, &path, scopes_len, lease.shard)?;
        if spaces.insert(scope, (machine, path)).is_some() {
            return Err(invalid());
        }
        index = index.checked_add(1).ok_or_else(invalid)?;
    }
    Ok(spaces)
}

async fn acquiring(
    pool: &PgPool,
    lease: &Lease,
    state: &State,
) -> Result<BTreeSet<u32>, Error> {
    let rows: Vec<i32> = sqlx::query_scalar(
        "SELECT scope FROM (
             SELECT DISTINCT ON (scope) scope, state
             FROM flow.scope WHERE run_id = $1 AND execution = $2
             ORDER BY scope, instance DESC
         ) latest WHERE state = 'acquiring'",
    )
    .bind(lease.run_id)
    .bind(lease.execution)
    .fetch_all(pool)
    .await?;
    let scopes_len = state.live().graph().scopes.len();
    let mut scopes = BTreeSet::new();
    for row in rows {
        let scope = u32::try_from(row).map_err(|_| invalid())?;
        if usize::try_from(scope).map_or(true, |index| index >= scopes_len) {
            return Err(invalid());
        }
        scopes.insert(scope);
    }
    Ok(scopes)
}

fn step_key_from_start(lease: &Lease, firing: u32, attempt: u32) -> Result<StepKey, Error> {
    let key = StepKey {
        run_id: lease.run_id,
        execution: lease.execution,
        firing: i64::from(firing),
        attempt: i32::try_from(attempt).map_err(|_| invalid())?,
    };
    Ok(key)
}

fn started(lease: &Lease, state: &State) -> Result<Vec<StepKey>, Error> {
    let commands = owed(state);
    let command_count = commands.len();
    let mut keys = Vec::new();
    let mut index = 0usize;
    while index < command_count {
        let command = commands.get(index).ok_or_else(invalid)?;
        if let Command::Start {
            firing, attempt, ..
        } = command
        {
            keys.push(step_key_from_start(lease, firing.get(), *attempt)?);
        }
        index = index.checked_add(1).ok_or_else(invalid)?;
    }
    if keys.len() > limits::MAX_LOG_RECORDS {
        return Err(invalid());
    }
    Ok(keys)
}

struct PrefetchRow {
    project: String,
    graph: CheckedGraph,
    runs: Vec<Uuid>,
    inputs: Vec<Vec<u8>>,
    digest: Vec<u8>,
}

fn decode_prefetch_row(row: sqlx::postgres::PgRow) -> Result<Option<PrefetchRow>, Error> {
    let project: String = row.try_get("project_id")?;
    if !valid_project(&project, row.try_get("slot")?) {
        return Ok(None);
    }
    let Ok(graph) = checked(row.try_get("body")?) else {
        return Ok(None);
    };
    let runs: Vec<Uuid> = row.try_get("runs")?;
    let inputs: Vec<Vec<u8>> = row.try_get("inputs")?;
    let digest: Vec<u8> = row.try_get("graph_digest")?;
    Ok(Some(PrefetchRow {
        project,
        graph,
        runs,
        inputs,
        digest,
    }))
}

fn prefetch_lease(part: &Partition, run_id: Uuid, digest: &[u8]) -> Lease {
    Lease {
        run_id,
        shard: part.lease.shard,
        execution: 0,
        next_seq: 0,
        lease_no: part.lease.lease_no,
        owner: part.lease.owner.to_owned(),
        digest: digest.to_owned(),
        version: ENGINE_VERSION,
    }
}

fn insert_prefetch_active(
    part: &mut Partition,
    lease: Lease,
    project: String,
    context: Value,
    graph: CheckedGraph,
) {
    let run_id = lease.run_id;
    part.cold.remove(&run_id);
    part.active.insert(
        run_id,
        Active {
            lease,
            project,
            context,
            state: scarlett_flow::start(graph),
            spaces: BTreeMap::new(),
            acquiring: BTreeSet::new(),
            readmit: false,
            records_since_snapshot: 0,
            bytes_since_snapshot: 0,
        },
    );
}

fn activate_prefetch_row(part: &mut Partition, row: PrefetchRow) -> Result<(), Error> {
    if row.runs.len() != row.inputs.len() {
        return Err(invalid());
    }
    let runs_len = row.runs.len();
    let mut pair_index = 0usize;
    while pair_index < runs_len {
        let run_id = row.runs.get(pair_index).ok_or_else(invalid)?.clone();
        let input = row.inputs.get(pair_index).ok_or_else(invalid)?.clone();
        let Ok(context) = start_context(&input) else {
            pair_index = pair_index.checked_add(1).ok_or_else(invalid)?;
            continue;
        };
        let lease = prefetch_lease(part, run_id, &row.digest);
        if part
            .cold
            .get(&run_id)
            .is_some_and(|expected| *expected != lease)
        {
            pair_index = pair_index.checked_add(1).ok_or_else(invalid)?;
            continue;
        }
        insert_prefetch_active(
            part,
            lease,
            row.project.to_owned(),
            context,
            row.graph.clone(),
        );
        pair_index = pair_index.checked_add(1).ok_or_else(invalid)?;
    }
    Ok(())
}

pub(super) async fn prefetch_starts(
    pool: &PgPool,
    part: &mut Partition,
    ids: &[Uuid],
) -> Result<(), Error> {
    let max_workflow_bytes = i32::try_from(limits::MAX_WORKFLOW_BYTES).map_err(|_| invalid())?;
    let mut rows = sqlx::query(
        "WITH fresh AS (
             SELECT r.graph_digest, r.project_id, array_agg(r.run_id ORDER BY r.run_id) AS runs,
                    array_agg(i.body ORDER BY r.run_id) AS inputs, s.slot
             FROM flow.run r JOIN flow.shard s USING (shard)
             JOIN flow.inbox i ON i.run_id=r.run_id AND i.shard=r.shard AND i.dedupe_key='start'
             WHERE r.run_id=ANY($1) AND r.shard=$2 AND r.engine_version=$3 AND s.engine_version=$3
               AND s.lease_no=$4 AND s.lease_owner=$5 AND s.lease_until>clock_timestamp()
               AND r.status='running' AND r.execution=0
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
    .bind(part.lease.owner.to_owned())
    .bind(max_workflow_bytes)
    .fetch(pool);
    let mut row_index = 0usize;
    while row_index < limits::MAX_LOG_RECORDS {
        let Some(row) = rows.try_next().await? else {
            break;
        };
        if let Some(row) = decode_prefetch_row(row)? {
            activate_prefetch_row(part, row)?;
        }
        row_index = row_index.checked_add(1).ok_or_else(invalid)?;
    }
    Ok(())
}

fn valid_project(project: &str, slot: i16) -> bool {
    if project.is_empty() || project.len() > 256 || project.chars().any(char::is_control) {
        return false;
    }
    slot == shard::for_project(project)
}

struct LoadedRecovery {
    project: String,
    context: Value,
    played: Playback,
    spaces: BTreeMap<u32, (String, String)>,
    acquiring: BTreeSet<u32>,
    keys: Vec<StepKey>,
}

async fn load_recovered(
    pool: &PgPool,
    lease: &Lease,
    audit: bool,
) -> Result<LoadedRecovery, Error> {
    let max_workflow_bytes = i32::try_from(limits::MAX_WORKFLOW_BYTES).map_err(|_| invalid())?;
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
    .bind(max_workflow_bytes)
    .fetch_optional(pool)
    .await?
    .ok_or_else(invalid)?;
    let project: String = row.try_get("project_id")?;
    if !valid_project(&project, row.try_get("slot")?) {
        return Err(invalid());
    }
    let context = start_context(row.try_get("input")?)?;
    let graph: &[u8] = row.try_get("graph")?;
    let played = playback(pool, lease, graph, &context, audit).await?;
    let spaces = held(pool, lease, &played.state).await?;
    let acquiring = acquiring(pool, lease, &played.state).await?;
    let keys = started(lease, &played.state)?;
    if played.records > played.state.record_count() {
        return Err(invalid());
    }
    Ok(LoadedRecovery {
        project,
        context,
        played,
        spaces,
        acquiring,
        keys,
    })
}

pub(super) async fn load(
    pool: &PgPool,
    lease: Lease,
    audit: bool,
) -> Result<Option<Active>, Error> {
    if lease.version != ENGINE_VERSION {
        return Ok(None);
    }
    let max_executions = i32::try_from(limits::MAX_EXECUTIONS).map_err(|_| invalid())?;
    let max_records = i64::try_from(limits::MAX_LOG_RECORDS).map_err(|_| invalid())?;
    if !(0..max_executions).contains(&lease.execution)
        || !(0..=max_records).contains(&lease.next_seq)
    {
        return Err(invalid());
    }
    let recovered = load_recovered(pool, &lease, audit).await;
    let (project, context, played, spaces, acquiring, keys) = match recovered {
        Ok(recovered) => (
            recovered.project,
            recovered.context,
            recovered.played,
            recovered.spaces,
            recovered.acquiring,
            recovered.keys,
        ),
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
        acquiring,
        readmit: true,
        state: played.state,
        records_since_snapshot: played.records,
        bytes_since_snapshot: played.bytes,
    }))
}
