use std::cmp::Reverse;
use std::collections::HashMap;

use crate::boards::Board;
use serde_json::Value;

use super::scope::Scope;
use super::store::{Notification, SessionsStore, WorkItem};
use crate::processors::js::Thrown;
use crate::processors::signal::escape_text;

pub const MAX_AGE_MS: i64 = 86_400_000;
pub const QUIET_MS: i64 = 600_000;
pub const MAX_ROWS: usize = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct LastReport {
    pub kind: String,
    pub at: String,
}

pub fn newest_notification(
    records: &[Notification],
    matches: impl Fn(&Notification) -> bool,
) -> Option<&Notification> {
    let mut found: Option<&Notification> = None;
    for record in records {
        if matches(record) && found.is_none_or(|best| record.created_at > best.created_at) {
            found = Some(record);
        }
    }
    found
}

pub fn last_report(record: Option<&Notification>) -> Option<LastReport> {
    record.map(|record| LastReport {
        kind: record.kind.clone(),
        at: iso(record.created_at.timestamp_millis()),
    })
}

pub fn iso(ms: i64) -> String {
    match chrono::DateTime::from_timestamp_millis(ms) {
        Some(time) => time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        None => String::new(),
    }
}

pub fn item_label(item: &WorkItem) -> String {
    crate::agents::side_sessions::item_label(
        &item.id,
        item.work_item_metadata.as_ref(),
        item.card_metadata.as_ref(),
    )
}

pub fn stage_of(item: &WorkItem) -> Value {
    match item.stages.first() {
        None | Some(Value::Null) => Value::String("unknown".to_owned()),
        Some(stage) => stage.clone(),
    }
}

#[derive(Debug, Clone)]
pub struct SideRow {
    pub session_id: String,
    pub title: Value,
    pub state: &'static str,
    pub last_report: Option<LastReport>,
    pub muted: bool,
    pub last_activity_ms: i64,
}

pub fn list_side_sessions<S: SessionsStore + ?Sized>(
    store: &S,
    scope: &Scope,
    records: &[Notification],
) -> Result<Vec<SideRow>, Thrown> {
    let rows = store.sessions_by_origin(&scope.org_id, &scope.session_id)?;
    let mut out = Vec::new();
    for row in rows {
        if row.factory_project_id.as_deref() != Some(scope.factory_project_id.as_str()) {
            continue;
        }
        let last = newest_notification(records, |record| {
            record.attributes.get("from-session").map(String::as_str)
                == Some(row.session_id.as_str())
        });
        let running = store.is_running(&row.session_id)?;
        let parked = store.is_parked(&row.session_id)?;
        let blocked = last.is_some_and(|record| record.kind == "blocked");
        let state = if parked || (!running && blocked) {
            "parked"
        } else if running {
            "running"
        } else {
            "idle"
        };
        if let Some(binding) =
            store.active_run_binding(&scope.org_id, &scope.factory_project_id, &row.session_id)?
        {
            store.item_for_project(
                &scope.org_id,
                &scope.factory_project_id,
                &binding.work_item_id,
            )?;
        }
        let title = match row.title {
            None | Some(Value::Null) => Value::String(row.session_id.clone()),
            Some(title) => title,
        };
        out.push(SideRow {
            last_activity_ms: last
                .map_or(row.updated_at, |record| record.created_at)
                .timestamp_millis(),
            last_report: last_report(last),
            muted: row.origin_muted_at.is_some(),
            session_id: row.session_id,
            title,
            state,
        });
    }
    out.sort_by_key(|row| Reverse(row.last_activity_ms));
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct SideEntry {
    pub session_id: String,
    pub title: Value,
    pub state: &'static str,
    pub last_report: Option<LastReport>,
    pub muted: bool,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct Worker {
    pub role: String,
    pub session_id: String,
    pub state: &'static str,
    pub quiet_since: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FollowEntry {
    pub work_item_id: String,
    pub label: String,
    pub title: Option<Value>,
    pub stage: Value,
    pub worker: Option<Worker>,
    pub last_report: Option<LastReport>,
    pub active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct UserState {
    pub side: Vec<SideEntry>,
    pub following: Vec<FollowEntry>,
    pub more: usize,
    pub started_side_sessions: bool,
}

enum Entry {
    Side(SideEntry),
    Following(FollowEntry),
}

impl Entry {
    fn active(&self) -> bool {
        match self {
            Entry::Side(row) => row.active,
            Entry::Following(row) => row.active,
        }
    }
}

fn board_key(item: &WorkItem) -> Option<&str> {
    match &item.board {
        None | Some(Value::Null) => Some("work"),
        Some(Value::String(key)) => Some(key.as_str()),
        Some(_) => None,
    }
}

fn is_terminal(boards: &HashMap<String, Board>, item: &WorkItem, stage: &Value) -> bool {
    let (Some(key), Some(stage)) = (board_key(item), stage.as_str()) else {
        return false;
    };
    boards
        .get(key)
        .is_some_and(|board| board.is_terminal(stage))
}

fn side_entries(listed: Vec<SideRow>, now_ms: i64) -> (Vec<Entry>, bool) {
    let started_side_sessions = !listed.is_empty();
    let mut entries = Vec::new();
    for row in listed {
        if row.state != "running" && now_ms - row.last_activity_ms > MAX_AGE_MS {
            continue;
        }
        entries.push(Entry::Side(SideEntry {
            session_id: row.session_id,
            title: row.title,
            state: row.state,
            last_report: row.last_report,
            muted: row.muted,
            active: row.state != "idle",
        }));
    }
    (entries, started_side_sessions)
}

fn worker_state(
    binding: Option<&super::store::RunBinding>,
    records: &[Notification],
    running: bool,
    parked: bool,
    quiet: Option<String>,
) -> Result<Option<Worker>, Thrown> {
    let Some(binding) = binding else {
        return Ok(None);
    };
    let last_from_worker = newest_notification(records, |record| {
        record.attributes.get("from-session").map(String::as_str)
            == Some(binding.session_id.as_str())
    });
    let blocked = last_from_worker.is_some_and(|record| record.kind == "blocked");
    let state = if parked || (!running && blocked) {
        "parked"
    } else if running {
        "running"
    } else {
        "idle"
    };
    Ok(Some(Worker {
        role: binding.role.clone(),
        session_id: binding.session_id.clone(),
        state,
        quiet_since: quiet,
    }))
}

fn following_entry<S: SessionsStore + ?Sized>(
    store: &S,
    scope: &Scope,
    records: &[Notification],
    bindings: &[super::store::RunBinding],
    boards: &mut Option<HashMap<String, Board>>,
    item: &WorkItem,
    now_ms: i64,
) -> Result<Option<Entry>, Thrown> {
    let stage = stage_of(item);
    if boards.is_none() {
        *boards = Some(store.boards(&scope.org_id, &scope.factory_project_id)?);
    }
    let terminal = boards
        .as_ref()
        .is_some_and(|map| is_terminal(map, item, &stage));
    if terminal && now_ms - item.updated_at.timestamp_millis() > MAX_AGE_MS {
        return Ok(None);
    }
    let active = bindings
        .iter()
        .find(|binding| binding.work_item_id == item.id && binding.active);
    let label = item_label(item);
    let last = newest_notification(records, |record| {
        record.attributes.get("work-item").map(String::as_str) == Some(label.as_str())
            || (record.kind == "stage" && record.source_id.as_deref() == Some(item.id.as_str()))
    });
    let running = match active {
        Some(binding) => store.is_running(&binding.session_id)?,
        None => false,
    };
    let parked = match active {
        Some(binding) => store.is_parked(&binding.session_id)?,
        None => false,
    };
    let last_activity = match active {
        Some(binding) if running && !parked => store.last_activity(&binding.thread_id)?,
        _ => None,
    };
    let quiet = last_activity
        .filter(|at| now_ms - at.timestamp_millis() >= QUIET_MS)
        .map(|at| iso(at.timestamp_millis()));
    let worker = worker_state(active, records, running, parked, quiet)?;
    Ok(Some(Entry::Following(FollowEntry {
        work_item_id: item.id.clone(),
        label,
        title: item.title.clone(),
        stage,
        worker,
        last_report: last_report(last),
        active: running && !terminal,
    })))
}

fn following_entries<S: SessionsStore + ?Sized>(
    store: &S,
    scope: &Scope,
    records: &[Notification],
    subscriptions: &[String],
    items: &[WorkItem],
    bindings: &[super::store::RunBinding],
    now_ms: i64,
) -> Result<Vec<Entry>, Thrown> {
    let items_by_id: HashMap<&str, &WorkItem> =
        items.iter().map(|item| (item.id.as_str(), item)).collect();
    let mut boards = None;
    let mut entries = Vec::new();
    for work_item_id in subscriptions {
        let Some(item) = items_by_id.get(work_item_id.as_str()).copied() else {
            continue;
        };
        if let Some(entry) =
            following_entry(store, scope, records, bindings, &mut boards, item, now_ms)?
        {
            entries.push(entry);
        }
    }
    Ok(entries)
}

pub fn user_state<S: SessionsStore + ?Sized>(
    store: &S,
    scope: &Scope,
    now_ms: i64,
) -> Result<UserState, Thrown> {
    let records = store.notifications(&scope.thread_id)?;
    let listed = list_side_sessions(store, scope, &records)?;
    let (mut entries, started_side_sessions) = side_entries(listed, now_ms);
    let subscriptions =
        store.session_subscriptions(&scope.org_id, &scope.factory_project_id, &scope.session_id)?;
    let items = store.items_by_ids(&scope.org_id, &scope.factory_project_id, &subscriptions)?;
    let bindings = store.run_bindings(&scope.org_id, &scope.factory_project_id, &subscriptions)?;
    entries.extend(following_entries(
        store,
        scope,
        &records,
        &subscriptions,
        &items,
        &bindings,
        now_ms,
    )?);
    entries.sort_by_key(|entry| Reverse(entry.active()));
    let total = entries.len();
    let shown: Vec<Entry> = entries.into_iter().take(MAX_ROWS).collect();
    let more = total - shown.len();
    let mut state = UserState {
        side: Vec::new(),
        following: Vec::new(),
        more,
        started_side_sessions,
    };
    for entry in shown {
        match entry {
            Entry::Side(row) => state.side.push(row),
            Entry::Following(row) => state.following.push(row),
        }
    }
    Ok(state)
}

pub fn escape_value(value: Option<&Value>) -> Result<String, Thrown> {
    Ok(escape_text(crate::processors::js::string_arg(value)?))
}
