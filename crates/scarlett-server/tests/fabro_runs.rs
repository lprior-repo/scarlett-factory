#![forbid(unsafe_code)]

#[path = "../src/api/fabro/runs.rs"]
mod runs;

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{TimeZone, Utc};
use runs::{
    AllowAll, ArchiveOutcome, Authorizer, Capability, Deletion, Identity, ListPage, ListQuery,
    RunId, RunRecord, RunStatus, RunStore, RunsState, StoreError,
};
use serde_json::{json, Value};
use tower::ServiceExt as _;

fn id(text: &str) -> RunId {
    RunId::from_str(text).unwrap_or_else(|_| panic!("bad test id {text}"))
}

const A: &str = "01J0000000000000000000000A";
const B: &str = "01J0000000000000000000000B";
const C: &str = "01J0000000000000000000000C";
const ABSENT: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn at(second: i64) -> chrono::DateTime<Utc> {
    Utc.timestamp_opt(second, 0).single().unwrap_or_else(Utc::now)
}

struct FakeStore {
    projects: Mutex<HashSet<String>>,
    runs: Mutex<HashMap<RunId, RunRecord>>,
    titles: Mutex<HashMap<RunId, usize>>,
    settings: Mutex<HashMap<RunId, Value>>,
    run_projects: Mutex<HashMap<RunId, String>>,
    engine_children: Mutex<HashSet<RunId>>,
}

impl FakeStore {
    fn new() -> Self {
        Self {
            projects: Mutex::new(["project-a", "project-b"].into_iter().map(String::from).collect()),
            runs: Mutex::new(HashMap::new()),
            titles: Mutex::new(HashMap::new()),
            settings: Mutex::new(HashMap::new()),
            run_projects: Mutex::new(HashMap::new()),
            engine_children: Mutex::new(HashSet::new()),
        }
    }

    fn seed(&self, run: RunRecord) {
        self.seed_in("project-a", run);
    }

    fn seed_in(&self, project: &str, run: RunRecord) {
        let id = run.id;
        self.runs.lock().unwrap_or_else(|e| e.into_inner()).insert(id, run);
        self.run_projects.lock().unwrap_or_else(|e| e.into_inner()).insert(id, project.to_string());
    }

    fn mark_engine_child(&self, parent: RunId) {
        self.engine_children.lock().unwrap_or_else(|e| e.into_inner()).insert(parent);
    }

    fn record(&self, run: RunId) -> Option<RunRecord> {
        self.runs.lock().unwrap_or_else(|e| e.into_inner()).get(&run).cloned()
    }

    fn get_sync(&self, run: RunId, project: &str) -> Option<RunRecord> {
        if !self.visible(run, project) {
            return None;
        }
        self.record(run)
    }

    fn put_sync(&self, run: RunRecord) {
        let id = run.id;
        self.runs.lock().unwrap_or_else(|e| e.into_inner()).insert(id, run);
    }

    fn visible(&self, run: RunId, project: &str) -> bool {
        self.run_projects.lock().unwrap_or_else(|e| e.into_inner()).get(&run).is_some_and(|owner| owner == project)
    }

    fn title_writes(&self, run: RunId) -> usize {
        *self.titles.lock().unwrap_or_else(|e| e.into_inner()).get(&run).unwrap_or(&0)
    }
}

#[async_trait]
impl RunStore for FakeStore {
    fn project_exists(&self, project: &str) -> bool {
        self.projects.lock().unwrap_or_else(|e| e.into_inner()).contains(project)
    }

    async fn list(&self, project: &str, query: &ListQuery) -> Result<ListPage, StoreError> {
        let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let mut matching: Vec<RunRecord> = runs
            .values()
            .filter(|run| {
                self.visible(run.id, project)
                    && query.parent_id.is_none_or(|parent| run.parent_id == Some(parent))
                    && runs::port::matches_columns(run, &query.columns, query.include_archived)
            })
            .cloned()
            .collect();
        let total = matching.len() as u64;
        runs::port::sort_runs(&mut matching, query);
        let page: Vec<RunRecord> = matching
            .into_iter()
            .skip(query.offset)
            .take(query.limit)
            .collect();
        let children = page
            .iter()
            .map(|run| {
                let count = runs
                    .values()
                    .filter(|candidate| candidate.parent_id == Some(run.id) && self.visible(candidate.id, project))
                    .count() as u64;
                (run.id, count)
            })
            .collect();
        Ok(ListPage { runs: page, children, total })
    }

    async fn get(&self, project: &str, run: RunId) -> Result<Option<RunRecord>, StoreError> {
        Ok(self.get_sync(run, project))
    }

    async fn children_count(&self, project: &str, run: RunId) -> Result<u64, StoreError> {
        let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        Ok(runs.values().filter(|candidate| candidate.parent_id == Some(run) && self.visible(candidate.id, project)).count() as u64)
    }

    async fn engine_children_count(&self, project: &str, run: RunId) -> Result<u64, StoreError> {
        Ok((self.visible(run, project) && self.engine_children.lock().unwrap_or_else(|e| e.into_inner()).contains(&run)) as u64)
    }

    async fn identities(&self, project: &str) -> Result<Vec<Identity>, StoreError> {
        let runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        Ok(runs
            .values()
            .filter(|run| self.visible(run.id, project))
            .map(|run| Identity {
                id: run.id,
                workflow_slug: run.workflow_slug.clone(),
                workflow_name: run.workflow_name.clone(),
                repository_origin_url: run.repository_origin_url.clone(),
            })
            .collect())
    }

    async fn set_title(&self, project: &str, run: RunId, title: &str) -> Result<RunRecord, StoreError> {
        let mut current = self.get_sync(run, project).ok_or(StoreError::NotFound)?;
        if current.title != title {
            current.title = title.to_string();
            self.put_sync(current.clone());
            let mut writes = self.titles.lock().unwrap_or_else(|e| e.into_inner());
            *writes.entry(run).or_insert(0) += 1;
        }
        Ok(current)
    }

    async fn link_parent(&self, project: &str, run: RunId, parent: RunId) -> Result<RunRecord, StoreError> {
        if run == parent {
            return Err(StoreError::SelfParent);
        }
        let mut child = self.get_sync(run, project).ok_or(StoreError::NotFound)?;
        if !self.visible(parent, project) {
            return Err(StoreError::ParentNotFound);
        }
        let mut cursor = Some(parent);
        let mut visited = Vec::new();
        while let Some(current) = cursor {
            if current == run || visited.contains(&current) {
                return Err(StoreError::Cycle);
            }
            visited.push(current);
            match self.get_sync(current, project) {
                Some(record) => cursor = record.parent_id,
                None if current == parent => return Err(StoreError::ParentNotFound),
                None => cursor = None,
            }
        }
        child.parent_id = Some(parent);
        self.put_sync(child.clone());
        Ok(child)
    }

    async fn unlink_parent(&self, project: &str, run: RunId) -> Result<RunRecord, StoreError> {
        let mut child = self.get_sync(run, project).ok_or(StoreError::NotFound)?;
        child.parent_id = None;
        self.put_sync(child.clone());
        Ok(child)
    }

    async fn archive(&self, project: &str, run: RunId) -> Result<(ArchiveOutcome, RunRecord), StoreError> {
        let mut record = self.get_sync(run, project).ok_or(StoreError::NotFound)?;
        if record.archived_at.is_some() {
            return Ok((ArchiveOutcome::AlreadyArchived, record));
        }
        if !record.status.is_terminal() {
            return Err(StoreError::Active);
        }
        record.archived_at = Some(at(999));
        self.put_sync(record.clone());
        Ok((ArchiveOutcome::Archived, record))
    }

    async fn unarchive(&self, project: &str, run: RunId) -> Result<(ArchiveOutcome, RunRecord), StoreError> {
        let mut record = self.get_sync(run, project).ok_or(StoreError::NotFound)?;
        if record.archived_at.is_some() {
            record.archived_at = None;
            self.put_sync(record.clone());
            return Ok((ArchiveOutcome::Unarchived, record));
        }
        if !record.status.is_terminal() {
            return Err(StoreError::Active);
        }
        Ok((ArchiveOutcome::NotArchived, record))
    }

    async fn delete(&self, project: &str, run: RunId, force: bool) -> Result<Deletion, StoreError> {
        let Some(record) = self.get_sync(run, project) else {
            return Ok(Deletion::AlreadyAbsent);
        };
        if !record.status.is_terminal() && !force {
            return Err(StoreError::Active);
        }
        if self.engine_children.lock().unwrap_or_else(|e| e.into_inner()).contains(&run) {
            return Err(StoreError::HasChildren);
        }
        self.runs.lock().unwrap_or_else(|e| e.into_inner()).remove(&run);
        self.run_projects.lock().unwrap_or_else(|e| e.into_inner()).remove(&run);
        Ok(Deletion::Deleted)
    }

    async fn settings(&self, project: &str, run: RunId) -> Result<Option<Value>, StoreError> {
        if self.get_sync(run, project).is_none() {
            return Err(StoreError::NotFound);
        }
        Ok(self.settings.lock().unwrap_or_else(|e| e.into_inner()).get(&run).cloned())
    }
}

struct Deny;

impl Authorizer for Deny {
    fn authorize(&self, _capability: Capability) -> Result<(), runs::ApiError> {
        Err(runs::ApiError::forbidden())
    }
}

fn app(store: Arc<FakeStore>) -> axum::Router {
    runs::router(RunsState { store, authorizer: Arc::new(AllowAll) })
}

fn denied_app(store: Arc<FakeStore>) -> axum::Router {
    runs::router(RunsState { store, authorizer: Arc::new(Deny) })
}

async fn call_with(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    project: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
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
    let request = builder.body(body).unwrap_or_else(|e| panic!("request: {e}"));
    let response = app.clone().oneshot(request).await.unwrap_or_else(|e| panic!("response: {e}"));
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap_or_else(|e| panic!("body: {e}"));
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into()))
    };
    (status, json)
}

async fn call(
    app: &axum::Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call_with(app, method, uri, body, Some("project-a")).await
}

fn data_strings(body: &Value, key: &str) -> Vec<String> {
    body["data"]
        .as_array()
        .map(|items| items.iter().map(|item| item[key].as_str().unwrap_or("").to_string()).collect())
        .unwrap_or_default()
}

fn seeded() -> Arc<FakeStore> {
    let store = Arc::new(FakeStore::new());
    let mut a = RunRecord::new(id(A), "b", RunStatus::Succeeded, at(1));
    a.workflow_slug = Some("my-flow".to_string());
    let mut b = RunRecord::new(id(B), "A", RunStatus::Running, at(2));
    b.workflow_slug = Some("my-flow".to_string());
    let c = RunRecord::new(id(C), "c", RunStatus::Failed(runs::FailureReason::Terminated), at(3));
    store.seed(a);
    store.seed(b);
    store.seed(c);
    store
}

#[tokio::test]
async fn ulid_codec_roundtrip_and_rejections() {
    let parsed = id("01ARZ3NDEKTSV4RRFFQ69G5FAV");
    assert_eq!(parsed.to_string(), "01ARZ3NDEKTSV4RRFFQ69G5FAV");
    assert_eq!(id(&parsed.to_string()), parsed);
    assert!(RunId::from_str("not-a-ulid").is_err());
    assert!(RunId::from_str("01ARZ3NDEKTSV4RRFFQ69G5FA").is_err());
    assert!(RunId::from_str("01ARZ3NDEKTSV4RRFFQ69G5FAVX").is_err());
    assert!(RunId::from_str("ZZARZ3NDEKTSV4RRFFQ69G5FAV").is_err());
    assert_eq!(id("01j0000000000000000000000a").to_string(), A);
}

#[tokio::test]
async fn list_defaults_to_created_desc_with_total() {
    let store = seeded();
    let (status, body) = call(&app(store), Method::GET, "/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    let ids = data_strings(&body, "id");
    assert_eq!(ids, vec![C.to_string(), B.to_string(), A.to_string()]);
    assert_eq!(body["meta"], json!({"has_more": false, "total": 3}));
}

#[tokio::test]
async fn list_paginates_and_clamps() {
    let store = seeded();
    let app = app(store);
    let (status, body) = call(&app, Method::GET, "/runs?page[limit]=2&page[offset]=0", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 2);
    assert_eq!(body["meta"], json!({"has_more": true, "total": 3}));
    let (_, body) = call(&app, Method::GET, "/runs?page[limit]=2&page[offset]=2", None).await;
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 1);
    assert_eq!(body["meta"]["has_more"], json!(false));
    let (_, body) = call(&app, Method::GET, "/runs?page[offset]=5", None).await;
    assert_eq!(body["data"], json!([]));
    assert_eq!(body["meta"], json!({"has_more": false, "total": 3}));
    let (_, body) = call(&app, Method::GET, "/runs?page[limit]=0", None).await;
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 1);
    let (_, body) = call(&app, Method::GET, "/runs?page[limit]=1000", None).await;
    assert_eq!(body["data"].as_array().map_or(0, Vec::len), 3);
}

#[tokio::test]
async fn list_archive_visibility_and_status_filter() {
    let store = seeded();
    store.put_sync({
        let mut run = store.get_sync(id(A), "project-a").unwrap_or_else(|| panic!("seeded"));
        run.archived_at = Some(at(50));
        run
    });
    let app = app(store);
    let (_, body) = call(&app, Method::GET, "/runs", None).await;
    assert_eq!(body["meta"]["total"], json!(2));
    let (_, body) = call(&app, Method::GET, "/runs?include_archived=true", None).await;
    assert_eq!(body["meta"]["total"], json!(3));
    let (_, body) = call(&app, Method::GET, "/runs?status=archived", None).await;
    assert_eq!(body["meta"]["total"], json!(1));
    assert_eq!(body["data"][0]["id"], json!(A));
    let (_, body) = call(&app, Method::GET, "/runs?status=succeeded", None).await;
    assert_eq!(body["meta"]["total"], json!(0));
}

#[tokio::test]
async fn list_parent_filter_and_children_count() {
    let store = seeded();
    let mut child = RunRecord::new(id("01J0000000000000000000000D"), "x", RunStatus::Succeeded, at(4));
    child.parent_id = Some(id(A));
    store.seed(child);
    let app = app(store);
    let (_, body) = call(&app, Method::GET, &format!("/runs?parent_id={A}"), None).await;
    assert_eq!(body["meta"]["total"], json!(1));
    let (_, body) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(body["children_count"], json!(1));
    let (_, body) = call(&app, Method::GET, "/runs?parent_id=01ARZ3NDEKTSV4RRFFQ69G5FAV", None).await;
    assert_eq!(body["meta"], json!({"has_more": false, "total": 0}));
}

#[tokio::test]
async fn list_sorts_by_title_case_insensitive() {
    let store = seeded();
    let app = app(store);
    let (_, body) = call(&app, Method::GET, "/runs?sort=title&direction=asc", None).await;
    let titles = data_strings(&body, "title");
    assert_eq!(titles, vec!["A".to_string(), "b".to_string(), "c".to_string()]);
}

#[tokio::test]
async fn resolve_by_prefix_and_workflow() {
    let store = seeded();
    let app = app(store);
    let (status, body) = call(&app, Method::GET, &format!("/runs/resolve?selector={A}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(A));
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=01J00000000000000000000", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body["errors"][0]["detail"].as_str().unwrap_or("").contains("Ambiguous prefix"));
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=%20%20", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("Run selector must not be empty."));
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=zzz", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body["errors"][0]["detail"],
        json!("No run found matching 'zzz' (tried run ID prefix and workflow name)")
    );
    let (status, _) = call(&app, Method::GET, "/runs/resolve?selector=01j0000000000000000000000a", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&app, Method::GET, "/runs/resolve?selector=my-flow", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(B));
}

#[tokio::test]
async fn retrieve_validates_id_and_presence() {
    let store = seeded();
    let app = app(store);
    let (status, body) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["id"], json!(A));
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    assert!(body.get("parent_id").is_none());
    assert_eq!(body["children_count"], json!(0));
    let (status, body) = call(&app, Method::GET, "/runs/not-a-ulid", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("Invalid run ID."));
    assert_eq!(body["errors"][0]["status"], json!("400"));
    assert_eq!(body["errors"][0]["title"], json!("Bad Request"));
    let (status, body) = call(&app, Method::GET, &format!("/runs/{ABSENT}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Run not found."));
}

#[tokio::test]
async fn update_title_rules_and_idempotence() {
    let store = seeded();
    let app = app(store.clone());
    let (status, body) = call(&app, Method::PATCH, &format!("/runs/{A}"), Some(json!({"title": "  New name  "}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["title"], json!("New name"));
    let (status, _) = call(&app, Method::PATCH, &format!("/runs/{A}"), Some(json!({"title": "New name"}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(store.title_writes(id(A)), 1);
    for (title, detail) in [
        ("   ", "run title must not be blank"),
        ("a\nb", "run title must be a single line"),
        ("Bad\rTitle", "run title must be a single line"),
    ] {
        let (status, body) = call(&app, Method::PATCH, &format!("/runs/{A}"), Some(json!({"title": title}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body["errors"][0]["detail"], json!(detail));
    }
    let long: String = std::iter::repeat('x').take(101).collect();
    let (status, body) = call(&app, Method::PATCH, &format!("/runs/{A}"), Some(json!({"title": long}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("run title must be at most 100 characters"));
    let hundred: String = std::iter::repeat('x').take(100).collect();
    let (status, _) = call(&app, Method::PATCH, &format!("/runs/{A}"), Some(json!({"title": hundred}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = call(&app, Method::PATCH, &format!("/runs/{ABSENT}"), Some(json!({"title": "x"}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_terminal_active_and_absent() {
    let store = seeded();
    let app = app(store.clone());
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, body) = call(&app, Method::DELETE, &format!("/runs/{B}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["errors"][0]["detail"].as_str().unwrap_or("").contains("cannot remove active run"));
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{B}?force=true"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{ABSENT}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn link_parent_validation_and_cycles() {
    let store = seeded();
    let app = app(store.clone());
    let (status, body) = call(&app, Method::PUT, &format!("/runs/{B}/parent"), Some(json!({"parent_id": A}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["parent_id"], json!(A));
    let (status, _) = call(&app, Method::PUT, &format!("/runs/{B}/parent"), Some(json!({"parent_id": A}))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&app, Method::PUT, &format!("/runs/{A}/parent"), Some(json!({"parent_id": A}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("A run cannot be its own parent."));
    let (status, body) = call(&app, Method::PUT, &format!("/runs/{A}/parent"), Some(json!({"parent_id": B}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("Parent link would create a cycle."));
    let (status, body) = call(&app, Method::PUT, &format!("/runs/{C}/parent"), Some(json!({"parent_id": ABSENT}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Parent run not found."));
    let (status, _) = call(&app, Method::PUT, &format!("/runs/{C}/parent"), Some(json!({"parent_id": "nope"}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = call(&app, Method::PUT, &format!("/runs/{ABSENT}/parent"), Some(json!({"parent_id": A}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, body) = call(&app, Method::GET, &format!("/runs/{A}"), None).await;
    assert_eq!(body["children_count"], json!(1));
}

#[tokio::test]
async fn unlink_parent_omits_key_and_is_idempotent() {
    let store = seeded();
    store.put_sync({
        let mut run = store.get_sync(id(B), "project-a").unwrap_or_else(|| panic!("seeded"));
        run.parent_id = Some(id(A));
        run
    });
    let app = app(store);
    let (status, body) = call(&app, Method::DELETE, &format!("/runs/{B}/parent"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("parent_id").is_none());
    let (status, body) = call(&app, Method::DELETE, &format!("/runs/{B}/parent"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.get("parent_id").is_none());
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{ABSENT}/parent"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn archive_and_unarchive_rules() {
    let store = seeded();
    let app = app(store.clone());
    let (status, body) = call(&app, Method::POST, &format!("/runs/{A}/archive"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lifecycle"]["archived"], json!(true));
    assert!(body["lifecycle"]["archived_at"].is_string());
    let first = body["lifecycle"]["archived_at"].clone();
    let (status, body) = call(&app, Method::POST, &format!("/runs/{A}/archive"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lifecycle"]["archived_at"], first);
    let (status, body) = call(&app, Method::POST, &format!("/runs/{B}/archive"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        json!(format!("run {B} must be terminal (succeeded, failed, or dead) to archive; current status is running"))
    );
    let (status, _) = call(&app, Method::POST, &format!("/runs/{ABSENT}/archive"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&app, Method::POST, &format!("/runs/{A}/unarchive"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    assert_eq!(body["lifecycle"]["archived_at"], Value::Null);
    let (status, _) = call(&app, Method::POST, &format!("/runs/{A}/unarchive"), None).await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(&app, Method::POST, &format!("/runs/{B}/unarchive"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body["errors"][0]["detail"],
        json!(format!("run {B} is not archived (status: running); nothing to unarchive"))
    );
}

fn many_runs(store: &FakeStore, count: usize) -> Vec<String> {
    let mut ids = Vec::with_capacity(count);
    for index in 0..count {
        let id = RunId::from_u128(0x0100_0000_0000_0000_0000_0000_0000_0000u128 + index as u128);
        let text = id.to_string();
        store.seed(RunRecord::new(id, format!("run{index}"), RunStatus::Succeeded, at(index as i64 + 1)));
        ids.push(text);
    }
    ids
}

#[tokio::test]
async fn batch_archive_validates_ids_and_reports_per_item() {
    let store = Arc::new(FakeStore::new());
    let ids = many_runs(&store, 3);
    let mut running = RunRecord::new(id(B), "live", RunStatus::Running, at(50));
    running.title = "live".to_string();
    store.seed(running);
    let app = app(store);

    let (status, body) = call(&app, Method::POST, "/runs/archive", Some(json!({"run_ids": []}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("run_ids must contain at least one run ID."));

    let too_many: Vec<String> = (0..251).map(|index| RunId::from_u128(index as u128 + 1).to_string()).collect();
    let (status, body) = call(&app, Method::POST, "/runs/archive", Some(json!({"run_ids": too_many}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("run_ids must contain no more than 250 run IDs."));

    let (status, body) = call(&app, Method::POST, "/runs/archive", Some(json!({"run_ids": [A, A]}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("run_ids must not contain duplicate IDs."));

    let (status, body) = call(&app, Method::POST, "/runs/archive", Some(json!({"run_ids": ["nope"]}))).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("run_ids contains invalid run ID: nope"));

    let request = json!({"run_ids": [ids[0].clone(), B, ABSENT]});
    let (status, body) = call(&app, Method::POST, "/runs/archive", Some(request)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["summary"], json!({"requested": 3, "succeeded": 1, "failed": 2}));
    let results = body["results"].as_array().unwrap_or_else(|| panic!("results"));
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["ok"], json!(true));
    assert_eq!(results[0]["outcome"], json!("archived"));
    assert_eq!(results[0]["run"]["lifecycle"]["archived"], json!(true));
    assert_eq!(results[1]["ok"], json!(false));
    assert_eq!(results[1]["outcome"], json!("conflict"));
    assert!(results[1]["error"]["detail"].as_str().unwrap_or("").contains("must be terminal"));
    assert_eq!(results[2]["outcome"], json!("not_found"));

    let (status, body) = call(&app, Method::POST, "/runs/archive", Some(json!({"run_ids": [ids[0].clone()]}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"][0]["outcome"], json!("already_archived"));

    let (status, body) = call(&app, Method::POST, "/runs/unarchive", Some(json!({"run_ids": [ids[0].clone(), ids[1].clone()]}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"][0]["outcome"], json!("unarchived"));
    assert_eq!(body["results"][1]["outcome"], json!("not_archived"));
    assert_eq!(body["summary"], json!({"requested": 2, "succeeded": 2, "failed": 0}));
}

#[tokio::test]
async fn batch_archive_accepts_exactly_250() {
    let store = Arc::new(FakeStore::new());
    let ids = many_runs(&store, 250);
    let (status, body) = call(&app(store), Method::POST, "/runs/archive", Some(json!({"run_ids": ids}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["summary"], json!({"requested": 250, "succeeded": 250, "failed": 0}));
}

#[tokio::test]
async fn batch_delete_reports_outcomes() {
    let store = Arc::new(FakeStore::new());
    let ids = many_runs(&store, 2);
    store.seed(RunRecord::new(id(B), "live", RunStatus::Running, at(50)));
    let mut parent = RunRecord::new(id(C), "parent", RunStatus::Succeeded, at(60));
    parent.title = "parent".to_string();
    store.seed(parent);
    let mut child = RunRecord::new(id("01J0000000000000000000000D"), "child", RunStatus::Succeeded, at(61));
    child.parent_id = Some(id(C));
    store.seed(child);
    store.mark_engine_child(id(C));
    let app = app(store);

    let request = json!({"run_ids": [ids[0].clone(), B, ABSENT, C]});
    let (status, body) = call(&app, Method::POST, "/runs/delete", Some(request)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["summary"], json!({"requested": 4, "succeeded": 2, "failed": 2}));
    let results = body["results"].as_array().unwrap_or_else(|| panic!("results"));
    assert_eq!(results[0]["outcome"], json!("deleted"));
    assert_eq!(results[1]["outcome"], json!("conflict"));
    assert!(results[1]["error"]["detail"].as_str().unwrap_or("").contains("cannot remove active run"));
    assert_eq!(results[2]["outcome"], json!("already_absent"));
    assert_eq!(results[2]["ok"], json!(true));
    assert_eq!(results[3]["outcome"], json!("conflict"));
    assert!(results[3]["error"]["detail"].as_str().unwrap_or("").contains("engine children"));

    let (status, body) = call(&app, Method::POST, "/runs/delete", Some(json!({"run_ids": [B], "force": true}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["results"][0]["outcome"], json!("deleted"));
}

#[tokio::test]
async fn delete_rejects_run_with_engine_children() {
    let store = Arc::new(FakeStore::new());
    let mut parent = RunRecord::new(id(A), "parent", RunStatus::Succeeded, at(1));
    parent.title = "parent".to_string();
    store.seed(parent);
    let mut child = RunRecord::new(id(B), "child", RunStatus::Succeeded, at(2));
    child.parent_id = Some(id(A));
    store.seed(child);
    store.mark_engine_child(id(A));
    let (status, body) = call(&app(store), Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert!(body["errors"][0]["detail"].as_str().unwrap_or("").contains("engine children"));
}

#[tokio::test]
async fn delete_api_parent_preserves_child_reference() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "parent", RunStatus::Succeeded, at(1)));
    let mut child = RunRecord::new(id(B), "child", RunStatus::Succeeded, at(2));
    child.parent_id = Some(id(A));
    store.seed(child);
    let app = app(store.clone());
    let (status, _) = call(&app, Method::DELETE, &format!("/runs/{A}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (_, body) = call(&app, Method::GET, &format!("/runs/{B}"), None).await;
    assert_eq!(body["parent_id"], json!(A));
}

#[tokio::test]
async fn settings_endpoint() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "a", RunStatus::Succeeded, at(1)));
    store
        .settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id(B), json!({"model": "x"}));
    let app = app(store);
    let (status, _) = call(&app, Method::GET, &format!("/runs/{A}/settings"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, Method::GET, &format!("/runs/{ABSENT}/settings"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&app, Method::GET, "/runs/nope/settings", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn authorizer_denies_mutations_and_reads() {
    let store = seeded();
    let app = denied_app(store);
    for (method, uri) in [
        (Method::GET, format!("/runs/{A}")),
        (Method::GET, "/runs".to_string()),
        (Method::PATCH, format!("/runs/{A}")),
        (Method::DELETE, format!("/runs/{A}")),
        (Method::POST, format!("/runs/{A}/archive")),
    ] {
        let body = if method == Method::PATCH { Some(json!({"title": "x"})) } else { None };
        let (status, body) = call(&app, method, &uri, body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
        assert_eq!(body["errors"][0]["detail"], json!("Access denied."));
    }
}

#[tokio::test]
async fn foreign_project_is_invisible_and_untouched() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "local", RunStatus::Succeeded, at(1)));
    let mut foreign = RunRecord::new(id(B), "foreign", RunStatus::Succeeded, at(2));
    foreign.workflow_slug = Some("foreign-flow".to_string());
    store.seed_in("project-b", foreign);
    store.settings.lock().unwrap_or_else(|e| e.into_inner()).insert(id(B), json!({"project": "foreign"}));
    let local_app = app(store.clone());
    let (status, _) = call(&local_app, Method::GET, &format!("/runs/{B}"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&local_app, Method::PATCH, &format!("/runs/{B}"), Some(json!({"title": "changed"}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&local_app, Method::DELETE, &format!("/runs/{B}"), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = call(&local_app, Method::POST, &format!("/runs/{B}/archive"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&local_app, Method::GET, &format!("/runs/{B}/settings"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&local_app, Method::PUT, &format!("/runs/{B}/parent"), Some(json!({"parent_id": A}))).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = call(&local_app, Method::DELETE, &format!("/runs/{B}/parent"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, body) = call(&local_app, Method::GET, "/runs", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["meta"]["total"], json!(1));
    assert_eq!(body["data"][0]["id"], json!(A));
    let (_, body) = call(&local_app, Method::GET, &format!("/runs?parent_id={B}"), None).await;
    assert_eq!(body["meta"]["total"], json!(0));
    let (_, body) = call(&local_app, Method::GET, &format!("/runs/resolve?selector={B}"), None).await;
    assert_eq!(body["errors"][0]["status"], json!("404"));
    let (_, body) = call(&local_app, Method::POST, "/runs/archive", Some(json!({"run_ids": [B]}))).await;
    assert_eq!(body["results"][0]["outcome"], json!("not_found"));
    let (_, body) = call(&local_app, Method::POST, "/runs/delete", Some(json!({"run_ids": [B]}))).await;
    assert_eq!(body["results"][0]["outcome"], json!("already_absent"));
    let (_, body) = call(&local_app, Method::PUT, &format!("/runs/{A}/parent"), Some(json!({"parent_id": B}))).await;
    assert_eq!(body["errors"][0]["status"], json!("404"));

    let foreign_app = app(store.clone());
    let (_, body) = call_with(&foreign_app, Method::GET, &format!("/runs/{B}"), None, Some("project-b")).await;
    assert_eq!(body["title"], json!("foreign"));
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    let (_, body) = call_with(&foreign_app, Method::GET, &format!("/runs/{B}/settings"), None, Some("project-b")).await;
    assert_eq!(body["project"], json!("foreign"));
    let (_, body) = call_with(&foreign_app, Method::GET, "/runs", None, Some("project-b")).await;
    assert_eq!(body["meta"]["total"], json!(1));
    assert_eq!(body["data"][0]["id"], json!(B));
    let (_, body) = call_with(&foreign_app, Method::GET, &format!("/runs/resolve?selector=foreign-flow"), None, Some("project-b")).await;
    assert_eq!(body["id"], json!(B));
}

#[tokio::test]
async fn missing_project_header_is_rejected_and_unknown_project_is_404() {
    let store = Arc::new(FakeStore::new());
    store.seed(RunRecord::new(id(A), "local", RunStatus::Succeeded, at(1)));
    let app = app(store);
    let (status, body) = call_with(&app, Method::GET, "/runs", None, None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["errors"][0]["detail"], json!("X-Scarlett-Project header is required."));
    let (status, body) = call_with(&app, Method::GET, &format!("/runs/{A}"), None, Some("ghost")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["errors"][0]["detail"], json!("Project not found."));
    let (status, _) = call_with(&app, Method::GET, "/runs", None, Some("ghost")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn run_json_shape_matches_fabro_contract() {
    let store = seeded();
    let (_, body) = call(&app(store), Method::GET, &format!("/runs/{A}"), None).await;
    for key in [
        "id", "children_count", "title", "goal", "workflow", "automation", "repository",
        "created_by", "origin", "labels", "lifecycle", "sandbox", "models", "source_directory",
        "timestamps", "timing", "usage", "size", "ask_fabro", "diff", "pull_request",
        "current_question", "superseded_by", "retried_from", "links",
    ] {
        assert!(body.get(key).is_some(), "missing key {key}");
    }
    assert_eq!(body["created_by"], json!({"kind": "system", "system_kind": "engine"}));
    assert_eq!(body["origin"], json!({"kind": "api"}));
    assert_eq!(body["usage"], json!({"tokens": {}}));
    assert_eq!(body["size"], json!("XS"));
    assert_eq!(body["ask_fabro"]["available"], json!(false));
    assert_eq!(body["ask_fabro"]["unavailable_reason"], json!("no_sandbox"));
    assert_eq!(body["lifecycle"]["status"], json!({"kind": "succeeded", "reason": "completed"}));
    assert_eq!(body["lifecycle"]["archived"], json!(false));
    assert_eq!(body["lifecycle"]["archived_at"], Value::Null);
    assert!(body["timestamps"]["created_at"].is_string());
}
