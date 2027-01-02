use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use jiff::Timestamp;
use serde_json::{Value, json};
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::runs::access::{Access, Caller, CallerKind, Scope};
use crate::runs::port::{
    ArchiveOutcome, BoardColumn, Deletion, Direction, Identity, ListPage, ListQuery, Resolution,
    RunStore, RunView, Settings, Sort, StoreError,
};
use crate::runs::{self, ApiError, FailureReason, RunId, RunRecord, RunStatus, RunsState};

pub const A: &str = "01J0000000000000000000000A";
pub const B: &str = "01J0000000000000000000000B";
pub const C: &str = "01J0000000000000000000000C";
pub const ABSENT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
pub const PROJECT_A: &str = "00000000-0000-4000-8000-00000000000a";
pub const PROJECT_B: &str = "00000000-0000-4000-8000-00000000000b";
pub const GHOST: &str = "00000000-0000-4000-8000-00000000000c";

pub fn id(text: &str) -> RunId {
    RunId::from_str(text).unwrap_or_else(|_| panic!("bad test id {text}"))
}

pub fn at(second: i64) -> Timestamp {
    Timestamp::from_second(second).unwrap_or_else(|error| panic!("timestamp: {error}"))
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Clone, Copy)]
pub enum Who {
    Member,
    Outsider,
    Worker { run: RunId, run_tools: bool },
    Nobody,
    Anonymous,
}

struct TestCaller(Who);

#[async_trait]
impl Caller for TestCaller {
    fn kind(&self) -> CallerKind {
        match self.0 {
            Who::Worker { run, run_tools } => CallerKind::Worker { run, run_tools },
            Who::Nobody => CallerKind::Worker {
                run: RunId::from_u128(0),
                run_tools: false,
            },
            Who::Member | Who::Outsider | Who::Anonymous => CallerKind::User,
        }
    }

    async fn scope(&self, project: &str) -> Result<Scope, ApiError> {
        let member = !matches!(self.0, Who::Outsider) && [PROJECT_A, PROJECT_B].contains(&project);
        if !member {
            return Err(ApiError::not_found("Project not found.").with_code("project_not_found"));
        }
        Ok(Scope::new(
            "org",
            Uuid::parse_str(project).unwrap_or_default(),
        ))
    }
}

struct TestAccess(Who);

impl Access for TestAccess {
    fn authenticate(&self, _request: &Request<Body>) -> Result<Box<dyn Caller>, ApiError> {
        match self.0 {
            Who::Anonymous => Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "Authentication required.",
            )),
            who => Ok(Box::new(TestCaller(who))),
        }
    }
}

pub struct FakeStore {
    runs: Mutex<HashMap<RunId, (Uuid, RunRecord)>>,
    titles: Mutex<HashMap<RunId, usize>>,
    pub settings: Mutex<HashMap<RunId, Value>>,
    engine_children: Mutex<HashSet<RunId>>,
    failure: Mutex<Option<StoreError>>,
    queries: Mutex<Vec<ListQuery>>,
    calls: AtomicUsize,
}

fn project(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap_or_else(|error| panic!("project: {error}"))
}

impl FakeStore {
    pub fn new() -> Self {
        Self {
            runs: Mutex::new(HashMap::new()),
            titles: Mutex::new(HashMap::new()),
            settings: Mutex::new(HashMap::new()),
            engine_children: Mutex::new(HashSet::new()),
            failure: Mutex::new(None),
            queries: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
        }
    }

    pub fn seed(&self, run: RunRecord) {
        self.seed_in(PROJECT_A, run);
    }

    pub fn seed_in(&self, owner: &str, run: RunRecord) {
        lock(&self.runs).insert(run.id, (project(owner), run));
    }

    pub fn mark_engine_child(&self, parent: RunId) {
        lock(&self.engine_children).insert(parent);
    }

    pub fn fail_with(&self, error: StoreError) {
        *lock(&self.failure) = Some(error);
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    pub fn last_query(&self) -> ListQuery {
        lock(&self.queries)
            .last()
            .cloned()
            .unwrap_or_else(|| panic!("no list query"))
    }

    pub fn record(&self, run: RunId) -> Option<RunRecord> {
        lock(&self.runs).get(&run).map(|(_, record)| record.clone())
    }

    pub fn put_sync(&self, run: RunRecord) {
        if let Some((_, record)) = lock(&self.runs).get_mut(&run.id) {
            *record = run;
        }
    }

    pub fn title_writes(&self, run: RunId) -> usize {
        lock(&self.titles).get(&run).copied().unwrap_or(0)
    }

    fn begin(&self) -> Result<(), StoreError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match *lock(&self.failure) {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    fn find(&self, scope: &Scope, run: RunId) -> Option<RunRecord> {
        lock(&self.runs)
            .get(&run)
            .filter(|(owner, _)| scope.org() == "org" && *owner == scope.project())
            .map(|(_, record)| record.clone())
    }

    fn all(&self, scope: &Scope) -> Vec<RunRecord> {
        lock(&self.runs)
            .values()
            .filter(|(owner, _)| *owner == scope.project())
            .map(|(_, record)| record.clone())
            .collect()
    }

    fn view(&self, scope: &Scope, run: RunRecord) -> RunView {
        let children = self
            .all(scope)
            .iter()
            .filter(|candidate| candidate.parent_id == Some(run.id))
            .count() as u64;
        RunView {
            run,
            children,
            observed_at: at(1_000),
        }
    }
}

fn visible(run: &RunRecord, query: &ListQuery) -> bool {
    if query.columns.is_empty() {
        return query.include_archived || run.archived_at.is_none();
    }
    let column = match (run.archived_at, run.status) {
        (Some(_), _) => BoardColumn::Archived,
        (None, RunStatus::Running | RunStatus::WaitingBudget) => BoardColumn::Running,
        (None, RunStatus::Succeeded) => BoardColumn::Succeeded,
        (None, RunStatus::Failed(_)) => BoardColumn::Failed,
    };
    query.columns.contains(&column)
}

#[async_trait]
impl RunStore for FakeStore {
    async fn list(&self, scope: &Scope, query: &ListQuery) -> Result<ListPage, StoreError> {
        self.begin()?;
        lock(&self.queries).push(query.clone());
        let mut matching: Vec<RunRecord> = self
            .all(scope)
            .into_iter()
            .filter(|run| {
                query
                    .parent_id
                    .is_none_or(|parent| run.parent_id == Some(parent))
                    && visible(run, query)
            })
            .collect();
        matching.sort_by(|left, right| {
            let ordering = match query.sort {
                Sort::Title => left.title.to_lowercase().cmp(&right.title.to_lowercase()),
                _ => left.created_at.cmp(&right.created_at),
            };
            let ordering = match query.direction {
                Direction::Asc => ordering,
                Direction::Desc => ordering.reverse(),
            };
            ordering.then_with(|| right.id.cmp(&left.id))
        });
        let total = matching.len() as u64;
        let runs = matching
            .into_iter()
            .skip(query.offset as usize)
            .take(query.limit as usize)
            .map(|run| self.view(scope, run))
            .collect();
        Ok(ListPage { runs, total })
    }

    async fn get(&self, scope: &Scope, run: RunId) -> Result<RunView, StoreError> {
        self.begin()?;
        let run = self.find(scope, run).ok_or(StoreError::NotFound)?;
        Ok(self.view(scope, run))
    }

    async fn resolve(&self, scope: &Scope, selector: &str) -> Result<Resolution, StoreError> {
        self.begin()?;
        let mut runs = self.all(scope);
        runs.sort_by_key(|run| run.id);
        let named: Vec<Identity> = runs
            .iter()
            .filter(|run| run.id.to_string().starts_with(selector))
            .map(|run| Identity {
                id: run.id,
                workflow_slug: run.workflow_slug.clone(),
                workflow_name: run.workflow_name.clone(),
                repository_origin_url: run.repository_origin_url.clone(),
            })
            .collect();
        if named.len() > 1 {
            return Ok(Resolution::Ambiguous {
                total: named.len() as u64,
                first: named,
            });
        }
        let found = match named.first() {
            Some(identity) => self.find(scope, identity.id),
            None => {
                let selector = selector.to_lowercase();
                let normalized = selector.replace(['-', '_'], "");
                let mut named: Vec<RunRecord> = runs
                    .into_iter()
                    .filter(|run| {
                        [&run.workflow_slug, &run.workflow_name]
                            .into_iter()
                            .flatten()
                            .map(|name| name.as_str())
                            .any(|name| {
                                let name = name.to_lowercase();
                                name == selector
                                    || name.replace(['-', '_'], "") == normalized
                                    || name.contains(&selector)
                            })
                    })
                    .collect();
                named.sort_by(|left, right| {
                    right
                        .created_at
                        .cmp(&left.created_at)
                        .then_with(|| right.id.cmp(&left.id))
                });
                named.first().and_then(|run| self.find(scope, run.id))
            }
        };
        Ok(found.map_or(Resolution::Missing, |run| {
            Resolution::Found(Box::new(self.view(scope, run)))
        }))
    }

    async fn set_title(
        &self,
        scope: &Scope,
        run: RunId,
        title: &str,
    ) -> Result<RunView, StoreError> {
        self.begin()?;
        let mut current = self.find(scope, run).ok_or(StoreError::NotFound)?;
        if current.title != title {
            current.title = title.to_string();
            self.put_sync(current.clone());
            *lock(&self.titles).entry(run).or_insert(0) += 1;
        }
        Ok(self.view(scope, current))
    }

    async fn link_parent(
        &self,
        scope: &Scope,
        run: RunId,
        parent: RunId,
    ) -> Result<RunView, StoreError> {
        self.begin()?;
        let mut child = self.find(scope, run).ok_or(StoreError::NotFound)?;
        if run == parent {
            return Err(StoreError::SelfParent);
        }
        let mut cursor = self.find(scope, parent).ok_or(StoreError::ParentNotFound)?;
        while let Some(next) = cursor.parent_id {
            if next == run {
                return Err(StoreError::Cycle);
            }
            match self.find(scope, next) {
                Some(record) => cursor = record,
                None => break,
            }
        }
        child.parent_id = Some(parent);
        self.put_sync(child.clone());
        Ok(self.view(scope, child))
    }

    async fn unlink_parent(&self, scope: &Scope, run: RunId) -> Result<RunView, StoreError> {
        self.begin()?;
        let mut child = self.find(scope, run).ok_or(StoreError::NotFound)?;
        child.parent_id = None;
        self.put_sync(child.clone());
        Ok(self.view(scope, child))
    }

    async fn archive(
        &self,
        scope: &Scope,
        run: RunId,
    ) -> Result<(ArchiveOutcome, RunView), StoreError> {
        self.begin()?;
        let mut record = self.find(scope, run).ok_or(StoreError::NotFound)?;
        if record.archived_at.is_some() {
            return Ok((ArchiveOutcome::AlreadyArchived, self.view(scope, record)));
        }
        if !record.status.is_terminal() {
            return Err(StoreError::Active(record.status));
        }
        record.archived_at = Some(at(999));
        self.put_sync(record.clone());
        Ok((ArchiveOutcome::Archived, self.view(scope, record)))
    }

    async fn unarchive(
        &self,
        scope: &Scope,
        run: RunId,
    ) -> Result<(ArchiveOutcome, RunView), StoreError> {
        self.begin()?;
        let mut record = self.find(scope, run).ok_or(StoreError::NotFound)?;
        if record.archived_at.take().is_some() {
            self.put_sync(record.clone());
            return Ok((ArchiveOutcome::Unarchived, self.view(scope, record)));
        }
        if !record.status.is_terminal() {
            return Err(StoreError::Active(record.status));
        }
        Ok((ArchiveOutcome::NotArchived, self.view(scope, record)))
    }

    async fn delete(&self, scope: &Scope, run: RunId, force: bool) -> Result<Deletion, StoreError> {
        self.begin()?;
        let Some(record) = self.find(scope, run) else {
            return Ok(Deletion::AlreadyAbsent);
        };
        if !record.status.is_terminal() && !force {
            return Err(StoreError::Active(record.status));
        }
        if lock(&self.engine_children).contains(&run) {
            return Err(StoreError::HasChildren);
        }
        lock(&self.runs).remove(&run);
        lock(&self.settings).remove(&run);
        Ok(Deletion::Deleted)
    }

    async fn settings(&self, scope: &Scope, run: RunId) -> Result<Settings, StoreError> {
        self.begin()?;
        self.find(scope, run).ok_or(StoreError::NotFound)?;
        Ok(lock(&self.settings)
            .get(&run)
            .cloned()
            .map_or(Settings::NotStored, Settings::Stored))
    }
}

pub fn app_as(store: Arc<FakeStore>, who: Who) -> axum::Router {
    runs::router(RunsState {
        store,
        access: Arc::new(TestAccess(who)),
    })
}

pub fn app(store: Arc<FakeStore>) -> axum::Router {
    app_as(store, Who::Member)
}

pub async fn send(app: &axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(request)
        .await
        .unwrap_or_else(|error| panic!("response: {error}"));
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap_or_else(|error| panic!("body: {error}"));
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()))
    };
    (status, body)
}

pub async fn call_with(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    project: Option<&str>,
) -> (StatusCode, Value) {
    let mounted = if uri.starts_with("/api/v1") {
        uri.to_owned()
    } else {
        format!("/api/v1{uri}")
    };
    let mut builder = Request::builder().method(method).uri(mounted);
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project);
    }
    let body = match body {
        Some(value) => {
            builder = builder.header("content-type", "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let request = builder
        .body(body)
        .unwrap_or_else(|error| panic!("request: {error}"));
    send(app, request).await
}

pub async fn call(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call_with(app, method, uri, body, Some(PROJECT_A)).await
}

pub fn data_strings(body: &Value, key: &str) -> Vec<String> {
    body["data"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| item[key].as_str().unwrap_or("").to_string())
                .collect()
        })
        .unwrap_or_default()
}

pub fn seeded() -> Arc<FakeStore> {
    let store = Arc::new(FakeStore::new());
    let mut a = RunRecord::new(id(A), "b", RunStatus::Succeeded, at(1));
    a.workflow_slug = Some("my-flow".to_string());
    let mut b = RunRecord::new(id(B), "A", RunStatus::Running, at(2));
    b.workflow_slug = Some("my-flow".to_string());
    let c = RunRecord::new(
        id(C),
        "c",
        RunStatus::Failed(FailureReason::Terminated),
        at(3),
    );
    store.seed(a);
    store.seed(b);
    store.seed(c);
    store
}

pub fn many_runs(store: &FakeStore, count: usize) -> Vec<String> {
    let mut ids = Vec::with_capacity(count);
    for index in 0..count {
        let id = RunId::from_u128(0x0100_0000_0000_0000_0000_0000_0000_0000u128 + index as u128);
        let text = id.to_string();
        store.seed(RunRecord::new(
            id,
            format!("run{index}"),
            RunStatus::Succeeded,
            at(index as i64 + 1),
        ));
        ids.push(text);
    }
    ids
}
