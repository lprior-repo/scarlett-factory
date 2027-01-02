use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use scarlett_flow::{Record, State};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Row, Transaction};

use super::super::{ApiRunError, Scope, StageEvents, TimedRecord, branches, invalid, project_events, update_event};
use crate::flow::owner::wire;
use crate::flow::store::codec;

pub(super) struct Cache {
    pub execution: i32,
    pub seq: i64,
    pub snapshot: Vec<u8>,
    pub events: BTreeMap<u32, StageEvents>,
    pub branches: branches::Branches,
    pub last: DateTime<Utc>,
}

pub(super) struct Folded {
    pub cache: Cache,
    pub projection: super::super::Projection,
    pub count: usize,
    pub complete: bool,
}

pub(super) async fn fold(
    tx: &mut Transaction<'_, Postgres>, scope: &Scope, run: uuid::Uuid,
    execution: i32, seq: i64, previous: Option<&Cache>,
) -> Result<Folded, ApiRunError> {
    if execution < 0 || !(0..=100_000).contains(&seq) { return Err(invalid("invalid run projection bounds")); }
    let graph = sqlx::query("SELECT g.body, r.graph_digest FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest WHERE r.project_id = $1 AND r.run_id = $2")
        .bind(scope.project()).bind(run).fetch_one(&mut **tx).await?;
    let bytes: Vec<u8> = graph.try_get("body")?;
    let digest: Vec<u8> = graph.try_get("graph_digest")?;
    if Sha256::digest(&bytes).as_slice() != digest { return Err(invalid("graph digest mismatch")); }
    let graph = serde_json::from_slice(&bytes).map_err(|error| invalid(format!("{error}")))?;
    let graph = scarlett_flow::check(graph).map_err(|error| invalid(format!("{error:?}")))?;
    if serde_json::to_vec(graph.graph()).map_err(|error| invalid(error.to_string()))? != bytes { return Err(invalid("run graph digest mismatch")); }
    let previous = previous.filter(|cache| cache.execution == execution && cache.seq <= seq);
    let offset = previous.map_or(0, |cache| cache.seq);
    let state = match previous {
        Some(cache) => State::restore(graph, &cache.snapshot).map_err(|error| invalid(error.to_string()))?,
        None => scarlett_flow::start(graph),
    };
    let events = previous.map_or_else(BTreeMap::new, |cache| cache.events.clone());
    let branches = previous.map_or_else(|| branches::Branches::new(&[]), |cache| cache.branches.clone());
    let last = previous.map_or_else(Utc::now, |cache| cache.last);
    fold_tail(tx, run, execution, seq, offset, state, events, branches, last).await
}

async fn fold_tail(
    tx: &mut Transaction<'_, Postgres>, run: uuid::Uuid, execution: i32, seq: i64,
    mut offset: i64, mut state: State, mut events: BTreeMap<u32, StageEvents>,
    mut branches: branches::Branches, mut last: DateTime<Utc>,
) -> Result<Folded, ApiRunError> {
    let rows = sqlx::query("SELECT first_seq, count, body, recorded_at FROM flow.record WHERE run_id = $1 AND execution = $2 AND first_seq >= $3 AND first_seq < $4 ORDER BY first_seq LIMIT 100001")
        .bind(run).bind(execution).bind(offset).bind(seq).fetch_all(&mut **tx).await?;
    if rows.len() > 100_000 { return Err(invalid("run history bounds exceeded")); }
    let mut count = 0usize;
    for row in rows {
        let first: i64 = row.try_get("first_seq")?;
        let amount: i32 = row.try_get("count")?;
        if first != offset || amount <= 0 { return Err(invalid("run record gap")); }
        let body: Vec<u8> = row.try_get("body")?;
        let records = codec::decode(&body)?;
        if records.len() != usize::try_from(amount).map_err(|_| invalid("record count"))? { return Err(invalid("record count mismatch")); }
        last = row.try_get("recorded_at")?;
        let decoded = records.iter().map(wire::decode).collect::<Result<Vec<Record>, _>>()?;
        for (index, record) in decoded.iter().enumerate() {
            let number = offset.checked_add(i64::try_from(index).map_err(|_| invalid("record sequence"))?).and_then(|n| n.checked_add(1)).ok_or_else(|| invalid("record sequence"))?;
            update_event(&mut events, &TimedRecord { seq: u64::try_from(number).map_err(|_| invalid("record sequence"))?, recorded_at: last, record });
        }
        state = scarlett_flow::replay::observe_replay(state, &decoded, |state, record| branches.observe(state, record)).map_err(|error| invalid(error.to_string()))?;
        count = count.checked_add(decoded.len()).ok_or_else(|| invalid("record count"))?;
        offset = offset.checked_add(i64::from(amount)).ok_or_else(|| invalid("record sequence"))?;
        if offset > seq { return Err(invalid("run record overlap")); }
    }
    if offset != seq { return Err(invalid("run record gap")); }
    let projection = project_events(&state, events.clone(), last, BTreeMap::new(), branches.clone());
    let complete = state.finished();
    let snapshot = state.snapshot().map_err(|error| invalid(error.to_string()))?;
    Ok(Folded { cache: Cache { execution, seq, snapshot, events, branches, last }, projection, count, complete })
}
