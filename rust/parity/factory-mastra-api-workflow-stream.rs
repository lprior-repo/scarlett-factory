use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::{StreamExt, stream};
use serde_json::{Map, Value, json};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::watch;

const RECORD_SEPARATOR: char = '\u{1e}';
const CACHED_RUNS: usize = 64;
const CACHED_FRAMES: usize = 256;
const CACHED_BYTES_PER_RUN: usize = 1024 * 1024;

type EventCache = VecDeque<((String, String), Arc<CachedRun>)>;
static EVENT_CACHE: Mutex<EventCache> = Mutex::new(VecDeque::new());

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Default)]
struct History {
    frames: VecDeque<Bytes>,
    first: usize,
    bytes: usize,
    live: bool,
}

impl History {
    fn append(&mut self, frame: Bytes) {
        if frame.len() > CACHED_BYTES_PER_RUN {
            self.first = self.first.saturating_add(self.frames.len()).saturating_add(1);
            self.frames.clear();
            self.bytes = 0;
            return;
        }
        while self.frames.len() >= CACHED_FRAMES || self.bytes + frame.len() > CACHED_BYTES_PER_RUN {
            let Some(oldest) = self.frames.pop_front() else {
                break;
            };
            self.bytes -= oldest.len();
            self.first = self.first.saturating_add(1);
        }
        self.bytes += frame.len();
        self.frames.push_back(frame);
    }
}

#[derive(Default)]
struct CachedRun {
    history: Mutex<History>,
    changed: watch::Sender<()>,
}

fn lookup(cache: &EventCache, workflow_id: &str, run_id: &str) -> Option<usize> {
    cache
        .iter()
        .position(|((workflow, run), _)| workflow == workflow_id && run == run_id)
}

fn get_or_insert(cache: &mut EventCache, workflow_id: &str, run_id: &str) -> Option<Arc<CachedRun>> {
    if let Some(entry) = lookup(cache, workflow_id, run_id).and_then(|index| cache.remove(index)) {
        let run = Arc::clone(&entry.1);
        cache.push_back(entry);
        return Some(run);
    }
    if cache.len() >= CACHED_RUNS {
        let index = cache.iter().position(|(_, run)| !lock(&run.history).live)?;
        cache.remove(index);
    }
    let run = Arc::new(CachedRun::default());
    cache.push_back(((workflow_id.to_owned(), run_id.to_owned()), Arc::clone(&run)));
    Some(run)
}

pub(super) struct ResumeCache(Arc<CachedRun>);

pub(super) fn begin_resume(workflow_id: &str, run_id: &str) -> Option<ResumeCache> {
    let mut cache = lock(&EVENT_CACHE);
    let run = get_or_insert(&mut cache, workflow_id, run_id)?;
    {
        let mut history = lock(&run.history);
        if history.live {
            return None;
        }
        history.live = true;
    }
    Some(ResumeCache(run))
}

impl ResumeCache {
    pub(super) fn record(&self, frame: Bytes) {
        lock(&self.0.history).append(frame);
        self.0.changed.send_replace(());
    }
}

impl Drop for ResumeCache {
    fn drop(&mut self) {
        lock(&self.0.history).live = false;
        self.0.changed.send_replace(());
    }
}

fn framed(event: &str) -> String {
    let mut framed = String::with_capacity(event.len() + 1);
    framed.push_str(event);
    framed.push(RECORD_SEPARATOR);
    framed
}

pub(super) fn frame(events: &[String]) -> String {
    events.iter().map(|event| framed(event)).collect()
}

pub(super) fn event_frame(run_id: &str, kind: &str, payload: Value) -> Bytes {
    let mut event = json!({"type": kind, "runId": run_id, "from": "WORKFLOW", "payload": payload})
        .to_string();
    event.push(RECORD_SEPARATOR);
    Bytes::from(event)
}

fn executed_steps(run: &Value) -> impl Iterator<Item = (&str, &Value)> {
    run["stepExecutionPath"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|id| (id, &run["steps"][id]))
}

fn step_result(id: &str, call_id: &str, record: &Value, named: bool) -> Value {
    let mut payload = Map::new();
    if named {
        payload.insert("stepName".to_owned(), json!(id));
    }
    payload.insert("id".to_owned(), json!(id));
    payload.insert("stepCallId".to_owned(), json!(call_id));
    payload.insert("startedAt".to_owned(), record["startedAt"].clone());
    payload.insert("status".to_owned(), record["status"].clone());
    let key = if record["status"] == "failed" {
        "error"
    } else {
        "output"
    };
    payload.insert(key.to_owned(), record[key].clone());
    payload.insert("endedAt".to_owned(), record["endedAt"].clone());
    Value::Object(payload)
}

fn new_events(workflow_id: &str, run_id: &str, run: &Value) -> Vec<String> {
    let mut events = vec![
        json!({
            "type": "workflow-start",
            "runId": run_id,
            "from": "WORKFLOW",
            "payload": {"workflowId": workflow_id}
        })
        .to_string(),
    ];
    for (id, record) in executed_steps(run) {
        let call_id = uuid::Uuid::new_v4().to_string();
        events.push(
            json!({
                "type": "workflow-step-start",
                "runId": run_id,
                "from": "WORKFLOW",
                "payload": {
                    "stepName": id,
                    "id": id,
                    "stepCallId": call_id,
                    "startedAt": record["startedAt"],
                    "status": "running"
                }
            })
            .to_string(),
        );
        events.push(
            json!({
                "type": "workflow-step-result",
                "runId": run_id,
                "from": "WORKFLOW",
                "payload": step_result(id, &call_id, record, true)
            })
            .to_string(),
        );
    }
    let mut payload = json!({
        "workflowStatus": run["status"],
        "metadata": {},
        "output": {"usage": {}}
    });
    if run["status"] == "success" {
        payload["finalWorkflowResult"] = run["result"].clone();
    }
    events.push(
        json!({
            "type": "workflow-finish",
            "runId": run_id,
            "from": "WORKFLOW",
            "payload": payload
        })
        .to_string(),
    );
    events
}

fn legacy_events(run_id: &str, run: &Value) -> Vec<String> {
    let mut events = vec![json!({"type": "start", "payload": {"runId": run_id}}).to_string()];
    for (id, record) in executed_steps(run) {
        let call_id = uuid::Uuid::new_v4().to_string();
        events.push(
            json!({
                "type": "step-start",
                "payload": {
                    "id": id,
                    "stepCallId": call_id,
                    "startedAt": record["startedAt"],
                    "status": "running",
                    "request": {}
                }
            })
            .to_string(),
        );
        events.push(
            json!({
                "type": "step-result",
                "payload": step_result(id, &call_id, record, false)
            })
            .to_string(),
        );
        events.push(
            json!({
                "type": "step-finish",
                "payload": {"id": id, "stepCallId": call_id, "metadata": {}}
            })
            .to_string(),
        );
    }
    events.push(json!({"type": "finish", "payload": {"runId": run_id}}).to_string());
    events
}

pub(super) fn respond(body: Body, headers: &HeaderMap) -> Response {
    let mut response =
        (StatusCode::OK, [(header::CONTENT_TYPE, "text/plain")], body).into_response();
    super::factory_health::add_cors(headers, response.headers_mut());
    response
}

pub(super) fn record_run(
    workflow_id: &str,
    run_id: &str,
    run: &Value,
    legacy: bool,
    headers: &HeaderMap,
) -> Response {
    let events = if legacy {
        legacy_events(run_id, run)
    } else {
        new_events(workflow_id, run_id, run)
    };
    let body = frame(&events);
    let mut cache = lock(&EVENT_CACHE);
    if let Some(run) = get_or_insert(&mut cache, workflow_id, run_id) {
        let mut history = lock(&run.history);
        if !history.live {
            for event in events {
                history.append(Bytes::from(framed(&event)));
            }
        }
    }
    respond(Body::from(body), headers)
}

pub(super) fn observe(
    workflow_id: &str,
    run_id: &str,
    offset: usize,
    keep_open: bool,
    headers: &HeaderMap,
) -> Response {
    let run = {
        let cache = lock(&EVENT_CACHE);
        lookup(&cache, workflow_id, run_id)
            .and_then(|index| cache.get(index))
            .map(|(_, run)| Arc::clone(run))
    };
    if keep_open {
        let events = run
            .map(|run| lock(&run.history).frames.clone())
            .unwrap_or_default();
        let replay = stream::iter(events.into_iter().map(Ok::<_, Infallible>));
        return respond(Body::from_stream(replay.chain(stream::pending())), headers);
    }
    let Some(run) = run else {
        return respond(Body::empty(), headers);
    };
    let changed = run.changed.subscribe();
    let replay = stream::unfold(
        (Arc::downgrade(&run), changed, offset),
        |(run, mut changed, mut offset)| async move {
            loop {
                let (frame, live) = {
                    let entry = run.upgrade()?;
                    let history = lock(&entry.history);
                    offset = offset.max(history.first);
                    (
                        history.frames.get(offset - history.first).cloned(),
                        history.live,
                    )
                };
                if let Some(frame) = frame {
                    return Some((
                        Ok::<_, Infallible>(frame),
                        (run, changed, offset.saturating_add(1)),
                    ));
                }
                if !live || changed.changed().await.is_err() {
                    return None;
                }
            }
        },
    );
    respond(Body::from_stream(replay), headers)
}
