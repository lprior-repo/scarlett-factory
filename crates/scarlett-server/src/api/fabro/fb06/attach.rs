use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use scarlett_runtime::api_runs::{
    self, EventSource, GuardError, PgEventSource, StreamGuard, StreamItem, StreamPageRequest,
};
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use uuid::Uuid;

use super::events::query;
use super::{database, internal, redactor, run_id};
use crate::api::parity::{ApiError, ApiPrincipal, PrincipalKind, ProjectScope};
use crate::parity::stream::{FABRO_KEEP_ALIVE, FABRO_KEEP_ALIVE_EVERY, fabro_frame};

const SUBSCRIBER_BUFFER: usize = 256;
const RUN_BATCH: usize = 32;
const EVENT_BATCH: usize = 256;
const POLL_INTERVAL: Duration = Duration::from_millis(250);
const REFRESH_INTERVAL: Duration = Duration::from_secs(2);

static HUBS: LazyLock<Mutex<HashMap<(String, String), Arc<Hub>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Close {
    Slow,
    AccessChanged,
    VerificationFailed,
}

impl Close {
    fn message(self) -> &'static str {
        match self {
            Close::Slow => "reader too slow; reconnect each run with its after cursor",
            Close::AccessChanged => "project access changed; reconnect to attach again",
            Close::VerificationFailed => "project access could not be re-verified; reconnect",
        }
    }

    fn retryable(self) -> bool {
        matches!(self, Close::Slow | Close::VerificationFailed)
    }
}

#[derive(Clone, Copy)]
enum Access {
    Local,
    Credential { id: Uuid, kind: &'static str },
}

#[derive(Clone)]
struct Grants {
    access: Access,
    user: String,
    projects: Vec<Uuid>,
}

fn access(principal: &ApiPrincipal) -> Access {
    match principal.kind() {
        PrincipalKind::Local => Access::Local,
        PrincipalKind::Session { credential_id } => Access::Credential {
            id: *credential_id,
            kind: "session",
        },
        PrincipalKind::Token { credential_id } => Access::Credential {
            id: *credential_id,
            kind: "token",
        },
        PrincipalKind::Worker { credential_id, .. } => Access::Credential {
            id: *credential_id,
            kind: "worker",
        },
    }
}

fn grants(principal: &ApiPrincipal) -> Grants {
    Grants {
        access: access(principal),
        user: principal.user_id().to_owned(),
        projects: principal.projects().to_vec(),
    }
}

pub(super) struct RunGuard {
    pool: sqlx::PgPool,
    org: String,
    project: Uuid,
    run: Uuid,
    grants: Grants,
}

impl RunGuard {
    pub(super) fn for_request(
        pool: &sqlx::PgPool,
        principal: &ApiPrincipal,
        project: Uuid,
        run: Uuid,
    ) -> Self {
        Self {
            pool: pool.clone(),
            org: principal.org_id().to_owned(),
            project,
            run,
            grants: grants(principal),
        }
    }

    async fn worker_still_active(&self) -> Result<bool, GuardError> {
        let Access::Credential { id, kind: "worker" } = self.grants.access else {
            return Ok(true);
        };
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM scarlett_api_credentials \
             WHERE id = $1 AND org_id = $2 AND user_id = $3 AND kind = 'worker' \
               AND run_id = $4 AND revoked_at IS NULL AND expires_at > now())",
        )
        .bind(id)
        .bind(&self.org)
        .bind(&self.grants.user)
        .bind(self.run)
        .fetch_one(&self.pool)
        .await
        .map_err(|_| GuardError::Unavailable)
    }
}

impl StreamGuard for RunGuard {
    fn check(&self) -> Pin<Box<dyn Future<Output = Result<(), GuardError>> + Send + '_>> {
        Box::pin(async move {
            if !self.worker_still_active().await? {
                return Err(GuardError::Revoked);
            }
            let projects = current_projects(&self.pool, &self.org, &self.grants)
                .await
                .map_err(|_| GuardError::Unavailable)?;
            if projects.contains(&self.project) {
                Ok(())
            } else {
                Err(GuardError::Revoked)
            }
        })
    }
}

#[derive(Clone, Default)]
struct Filter {
    granted: Vec<Uuid>,
    project: Option<Uuid>,
    runs: Option<HashSet<Uuid>>,
}

impl Filter {
    fn projects(&self) -> Vec<Uuid> {
        match self.project {
            Some(project) if self.granted.contains(&project) => vec![project],
            Some(_) => Vec::new(),
            None => self.granted.clone(),
        }
    }

    fn allows(&self, project: Uuid, run: Uuid) -> bool {
        let project_allowed = match self.project {
            Some(allowed) => allowed == project && self.granted.contains(&project),
            None => self.granted.contains(&project),
        };
        project_allowed && self.runs.as_ref().is_none_or(|runs| runs.contains(&run))
    }
}

struct Subscription {
    grants: Grants,
    filter: Filter,
    positions: HashMap<Uuid, u64>,
    sender: mpsc::Sender<Arc<StreamItem>>,
    closed: oneshot::Sender<Close>,
}

#[derive(Clone)]
struct Subscriber {
    id: u64,
    grants: Grants,
    filter: Filter,
}

struct HubState {
    next_subscriber: u64,
    subscribers: HashMap<u64, Subscription>,
    scan_after: Option<Uuid>,
    refreshed_at: tokio::time::Instant,
}

struct Hub {
    pool: sqlx::PgPool,
    org: String,
    state: AsyncMutex<HubState>,
    started: AtomicBool,
}

struct Client {
    hub: Arc<Hub>,
    id: u64,
    receiver: mpsc::Receiver<Arc<StreamItem>>,
    closed: oneshot::Receiver<Close>,
}

impl Drop for Client {
    fn drop(&mut self) {
        let hub = Arc::clone(&self.hub);
        let id = self.id;
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                hub.state.lock().await.subscribers.remove(&id);
            });
        }
    }
}

pub(super) async fn global(request: &Request, pool: &sqlx::PgPool) -> Result<Response, ApiError> {
    let principal = request
        .extensions()
        .get::<ApiPrincipal>()
        .ok_or_else(ApiError::unauthorized)?;
    principal.require_user()?;
    let grants = grants(principal);
    let project = if request.headers().contains_key(ProjectScope::HEADER) {
        Some(
            ProjectScope::from_headers(pool, principal, request.headers())
                .await?
                .project_id(),
        )
    } else {
        None
    };
    let hub = shared_hub(pool.clone(), principal.org_id());
    hub.start();
    let (sender, receiver) = mpsc::channel(SUBSCRIBER_BUFFER);
    let (closed, close_receiver) = oneshot::channel();
    let id = hub
        .subscribe(
            grants,
            Filter {
                granted: Vec::new(),
                project,
                runs: run_filter(request)?,
            },
            sender,
            closed,
        )
        .await?;
    Ok(response(
        Client {
            hub,
            id,
            receiver,
            closed: close_receiver,
        },
        redactor(request.headers()),
    ))
}

fn shared_hub(pool: sqlx::PgPool, org: &str) -> Arc<Hub> {
    let options = pool.connect_options();
    let database = format!(
        "{}:{}/{}",
        options.get_host(),
        options.get_port(),
        options.get_database().unwrap_or("")
    );
    let mut hubs = HUBS.lock().unwrap_or_else(|error| error.into_inner());
    Arc::clone(hubs.entry((org.to_owned(), database)).or_insert_with(|| {
        Arc::new(Hub {
            pool,
            org: org.to_owned(),
            state: AsyncMutex::new(HubState {
                next_subscriber: 0,
                subscribers: HashMap::new(),
                scan_after: None,
                refreshed_at: tokio::time::Instant::now(),
            }),
            started: AtomicBool::new(false),
        })
    }))
}

impl Hub {
    fn start(self: &Arc<Self>) {
        if self.started.swap(true, Ordering::AcqRel) {
            return;
        }
        let hub = Arc::clone(self);
        tokio::spawn(async move { hub.read().await });
    }

    async fn subscribe(
        &self,
        grants: Grants,
        mut filter: Filter,
        sender: mpsc::Sender<Arc<StreamItem>>,
        closed: oneshot::Sender<Close>,
    ) -> Result<u64, ApiError> {
        filter.granted = current_projects(&self.pool, &self.org, &grants)
            .await
            .map_err(database)?;
        let projects = filter.projects();
        if projects.is_empty() && (filter.project.is_some() || filter.runs.is_some()) {
            return Err(ApiError::not_found("Project not found."));
        }
        let positions = if projects.is_empty() {
            HashMap::new()
        } else {
            if let Some(runs) = &filter.runs {
                validate_runs(&self.pool, &self.org, &projects, runs).await?;
            }
            head_cursors(&self.pool, &self.org, &projects, filter.runs.as_ref()).await?
        };
        let mut state = self.state.lock().await;
        state.next_subscriber = state.next_subscriber.saturating_add(1);
        let id = state.next_subscriber;
        state.subscribers.insert(
            id,
            Subscription {
                grants,
                filter,
                positions,
                sender,
                closed,
            },
        );
        Ok(id)
    }

    async fn read(self: Arc<Self>) {
        loop {
            if self.state.lock().await.subscribers.is_empty() {
                tokio::time::sleep(POLL_INTERVAL).await;
                continue;
            }
            if self.refresh_due().await {
                if self.refresh().await.is_err() {
                    self.close_all(Close::VerificationFailed).await;
                    continue;
                }
            }
            let _ = self.poll().await;
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    async fn refresh_due(&self) -> bool {
        self.state.lock().await.refreshed_at.elapsed() >= REFRESH_INTERVAL
    }

    async fn subscribers(&self) -> Vec<Subscriber> {
        self.state
            .lock()
            .await
            .subscribers
            .iter()
            .map(|(id, subscription)| Subscriber {
                id: *id,
                grants: subscription.grants.clone(),
                filter: subscription.filter.clone(),
            })
            .collect()
    }

    async fn refresh(&self) -> Result<(), ()> {
        let subscribers = self.subscribers().await;
        let mut current = Vec::with_capacity(subscribers.len());
        for subscriber in &subscribers {
            let granted = current_projects(&self.pool, &self.org, &subscriber.grants)
                .await
                .map_err(|_| ())?;
            current.push((subscriber.id, granted));
        }
        let mut state = self.state.lock().await;
        for (id, granted) in current {
            let changed = state
                .subscribers
                .get(&id)
                .is_some_and(|stored| stored.filter.granted != granted);
            if changed {
                if let Some(removed) = state.subscribers.remove(&id) {
                    let _ = removed.closed.send(Close::AccessChanged);
                }
            }
        }
        state.refreshed_at = tokio::time::Instant::now();
        Ok(())
    }

    async fn close_all(&self, close: Close) {
        let mut state = self.state.lock().await;
        for (_, removed) in state.subscribers.drain() {
            let _ = removed.closed.send(close);
        }
    }

    async fn poll(&self) -> Result<(), ()> {
        let subscribers = self.subscribers().await;
        let projects = authorized_projects(&subscribers);
        if projects.is_empty() {
            return Ok(());
        }
        let mut after = self.state.lock().await.scan_after;
        let mut budget = EVENT_BATCH;
        loop {
            let rows = self.run_page(&projects, after).await.map_err(|_| ())?;
            if rows.is_empty() {
                self.state.lock().await.scan_after = None;
                return Ok(());
            }
            let more = rows.len() > RUN_BATCH;
            for row in rows.iter().take(RUN_BATCH) {
                let previous = after;
                after = Some(row.run);
                let position = {
                    let mut state = self.state.lock().await;
                    prepare_run(&mut state, row.project, row.run, row.head)
                };
                let Some(position) = position else {
                    continue;
                };
                if budget == 0 {
                    self.state.lock().await.scan_after = previous;
                    return Ok(());
                }
                match self
                    .read_run(row.project, row.run, position, &mut budget)
                    .await
                {
                    Ok(()) | Err(ReadRun::Missing) => {}
                    Err(ReadRun::Failed) => return Err(()),
                }
                if budget == 0 {
                    self.state.lock().await.scan_after = previous;
                    return Ok(());
                }
            }
            if !more {
                self.state.lock().await.scan_after = None;
                return Ok(());
            }
        }
    }

    async fn run_page(
        &self,
        projects: &[Uuid],
        after: Option<Uuid>,
    ) -> Result<Vec<RunRow>, sqlx::Error> {
        use sqlx::Row;
        let rows = sqlx::query(
            "SELECT m.run_id, m.project_id, \
             COALESCE((SELECT MAX(rs.first_stream_seq + rs.count - 1) \
                       FROM flow.run_stream rs WHERE rs.run_id = m.run_id), 0)::bigint AS head \
             FROM public.scarlett_api_runs m \
             WHERE m.org = $1 AND m.project_id = ANY($2) \
               AND ($3::uuid IS NULL OR m.run_id > $3) \
             ORDER BY m.run_id LIMIT $4",
        )
        .bind(&self.org)
        .bind(project_texts(projects))
        .bind(after)
        .bind((RUN_BATCH + 1) as i64)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let project_text: String = row.try_get("project_id")?;
                let project = Uuid::parse_str(&project_text).map_err(|error| {
                    sqlx::Error::Protocol(format!("invalid run project ID: {error}").into())
                })?;
                let head: i64 = row.try_get("head")?;
                let head = u64::try_from(head)
                    .map_err(|_| sqlx::Error::Protocol("invalid event stream head".into()))?;
                Ok(RunRow {
                    run: row.try_get("run_id")?,
                    project,
                    head,
                })
            })
            .collect()
    }

    async fn read_run(
        &self,
        project: Uuid,
        run: Uuid,
        mut after: u64,
        budget: &mut usize,
    ) -> Result<(), ReadRun> {
        loop {
            if *budget == 0 {
                return Ok(());
            }
            let scope = api_runs::Scope::new(self.org.clone(), project.to_string())
                .map_err(|_| ReadRun::Failed)?;
            let source = PgEventSource::new(self.pool.clone(), scope);
            let page = source
                .read_page(StreamPageRequest {
                    run,
                    after,
                    limit: (*budget).min(api_runs::STREAM_PAGE_MAX),
                })
                .await
                .map_err(|error| match error {
                    api_runs::SourceError::NotFound | api_runs::SourceError::Deleted => {
                        ReadRun::Missing
                    }
                    api_runs::SourceError::Failed(_) => ReadRun::Failed,
                })?;
            if page.items.is_empty() {
                return Ok(());
            }
            *budget = budget.saturating_sub(page.items.len());
            let more = page.has_more;
            let next = page.items.last().map(|item| item.seq);
            let mut state = self.state.lock().await;
            publish(&mut state, project, page.items);
            let empty = state.subscribers.is_empty();
            drop(state);
            if empty || !more {
                return Ok(());
            }
            let Some(next) = next else {
                return Ok(());
            };
            after = next;
        }
    }
}

#[derive(Clone, Copy)]
enum ReadRun {
    Missing,
    Failed,
}

struct RunRow {
    run: Uuid,
    project: Uuid,
    head: u64,
}

fn prepare_run(state: &mut HubState, project: Uuid, run: Uuid, head: u64) -> Option<u64> {
    let mut after = None;
    for subscription in state.subscribers.values_mut() {
        if !subscription.filter.allows(project, run) {
            continue;
        }
        let position = *subscription.positions.entry(run).or_insert(0);
        if position >= head {
            continue;
        }
        after = Some(after.map_or(position, |current: u64| current.min(position)));
    }
    after
}

fn publish(state: &mut HubState, project: Uuid, items: Vec<StreamItem>) {
    let mut slow = Vec::new();
    for item in items {
        let run = item.run;
        let seq = item.seq;
        let item = Arc::new(item);
        for (id, subscription) in &mut state.subscribers {
            if slow.contains(id) || !subscription.filter.allows(project, run) {
                continue;
            }
            let position = subscription.positions.entry(run).or_insert(0);
            if seq <= *position {
                continue;
            }
            match subscription.sender.try_send(Arc::clone(&item)) {
                Ok(()) => *position = seq,
                Err(_) => slow.push(*id),
            }
        }
    }
    for id in slow {
        if let Some(removed) = state.subscribers.remove(&id) {
            let _ = removed.closed.send(Close::Slow);
        }
    }
}

fn authorized_projects(subscribers: &[Subscriber]) -> Vec<Uuid> {
    let mut projects = subscribers
        .iter()
        .flat_map(|subscriber| subscriber.filter.projects())
        .collect::<Vec<_>>();
    projects.sort_unstable();
    projects.dedup();
    projects
}

fn project_texts(projects: &[Uuid]) -> Vec<String> {
    projects.iter().map(Uuid::to_string).collect()
}

async fn validate_runs(
    pool: &sqlx::PgPool,
    org: &str,
    projects: &[Uuid],
    runs: &HashSet<Uuid>,
) -> Result<(), ApiError> {
    let ids = runs.iter().copied().collect::<Vec<_>>();
    let found = sqlx::query_scalar::<_, Uuid>(
        "SELECT run_id FROM public.scarlett_api_runs \
         WHERE org = $1 AND run_id = ANY($2::uuid[]) AND project_id = ANY($3)",
    )
    .bind(org)
    .bind(&ids)
    .bind(project_texts(projects))
    .fetch_all(pool)
    .await
    .map_err(database)?;
    if found.len() != runs.len() {
        return Err(ApiError::not_found("Run not found."));
    }
    Ok(())
}

async fn current_projects(
    pool: &sqlx::PgPool,
    org: &str,
    grants: &Grants,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let allowed = match grants.access {
        Access::Local => grants.projects.clone(),
        Access::Credential { id, kind } => {
            let projects = sqlx::query_scalar::<_, Vec<Uuid>>(
                "SELECT project_ids FROM scarlett_api_credentials \
                 WHERE id = $1 AND org_id = $2 AND user_id = $3 AND kind = $4 \
                   AND revoked_at IS NULL AND expires_at > now()",
            )
            .bind(id)
            .bind(org)
            .bind(&grants.user)
            .bind(kind)
            .fetch_optional(pool)
            .await?;
            match projects {
                Some(projects) => projects
                    .into_iter()
                    .filter(|project| grants.projects.contains(project))
                    .collect(),
                None => return Ok(Vec::new()),
            }
        }
    };
    if allowed.is_empty() {
        return Ok(Vec::new());
    }
    let mut projects = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM factory_projects \
         WHERE org_id = $1 AND id = ANY($2::uuid[]) ORDER BY id",
    )
    .bind(org)
    .bind(allowed)
    .fetch_all(pool)
    .await?;
    projects.sort_unstable();
    Ok(projects)
}

async fn head_cursors(
    pool: &sqlx::PgPool,
    org: &str,
    projects: &[Uuid],
    runs: Option<&HashSet<Uuid>>,
) -> Result<HashMap<Uuid, u64>, ApiError> {
    use sqlx::Row;
    let ids = runs.map(|runs| runs.iter().copied().collect::<Vec<_>>());
    let rows = sqlx::query(
        "SELECT m.run_id, COALESCE(MAX(rs.first_stream_seq + rs.count - 1), 0)::bigint AS head \
         FROM public.scarlett_api_runs m \
         LEFT JOIN flow.run_stream rs ON rs.run_id = m.run_id \
         WHERE m.org = $1 AND m.project_id = ANY($2) \
           AND ($3::uuid[] IS NULL OR m.run_id = ANY($3::uuid[])) \
         GROUP BY m.run_id",
    )
    .bind(org)
    .bind(project_texts(projects))
    .bind(&ids)
    .fetch_all(pool)
    .await
    .map_err(database)?;
    let mut result = HashMap::new();
    for row in rows {
        let run: Uuid = row.try_get("run_id").map_err(database)?;
        let head: i64 = row.try_get("head").map_err(database)?;
        let head = u64::try_from(head).map_err(|_| internal("invalid event stream head"))?;
        result.insert(run, head);
    }
    Ok(result)
}

fn response(client: Client, redactor: Option<scarlett_scrub::Redactor>) -> Response {
    let state = StreamState {
        client,
        redactor,
        cursors: HashMap::new(),
        keepalive: tokio::time::Instant::now() + FABRO_KEEP_ALIVE_EVERY,
        close: None,
        done: false,
    };
    let frames = futures_util::stream::unfold(state, |mut state| async move {
        if state.done {
            return None;
        }
        loop {
            if state.close.is_some() {
                match state.client.receiver.try_recv() {
                    Ok(item) => return Some((Ok(buffer_frame(&mut state, item)), state)),
                    Err(_) => {
                        let close = state.close.take().unwrap_or(Close::VerificationFailed);
                        state.done = true;
                        return Some((Ok(error_bytes(close, &state.cursors)), state));
                    }
                }
            }
            if let Some(close) = closed_now(&mut state.client.closed) {
                state.close = Some(close);
                continue;
            }
            let keepalive = tokio::time::sleep_until(state.keepalive);
            tokio::select! {
                biased;
                closed = &mut state.client.closed => {
                    state.close = Some(closed.unwrap_or(Close::VerificationFailed));
                }
                () = keepalive => {
                    state.keepalive = tokio::time::Instant::now() + FABRO_KEEP_ALIVE_EVERY;
                    return Some((Ok::<_, Infallible>(Bytes::from_static(FABRO_KEEP_ALIVE.as_bytes())), state));
                }
                received = state.client.receiver.recv() => {
                    match received {
                        Some(item) => return Some((Ok(buffer_frame(&mut state, item)), state)),
                        None => {
                            state.done = true;
                            return None;
                        }
                    }
                }
            }
        }
    });
    let mut response = Response::new(Body::from_stream(frames));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/event-stream"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    response
}

fn buffer_frame(state: &mut StreamState, item: Arc<StreamItem>) -> Bytes {
    let cursor = state.cursors.entry(item.run).or_insert(0);
    *cursor = (*cursor).max(item.seq);
    fabro_frame(&item, state.redactor.as_ref())
}

fn closed_now(receiver: &mut oneshot::Receiver<Close>) -> Option<Close> {
    use tokio::sync::oneshot::error::TryRecvError;
    match receiver.try_recv() {
        Ok(close) => Some(close),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Closed) => Some(Close::VerificationFailed),
    }
}

struct StreamState {
    client: Client,
    redactor: Option<scarlett_scrub::Redactor>,
    cursors: HashMap<Uuid, u64>,
    keepalive: tokio::time::Instant,
    close: Option<Close>,
    done: bool,
}

fn error_bytes(close: Close, cursors: &HashMap<Uuid, u64>) -> Bytes {
    let cursors = cursors
        .iter()
        .map(|(run, seq)| (api_runs::uuid_to_ulid(*run).to_string(), *seq))
        .collect::<HashMap<_, _>>();
    let body = serde_json::json!({
        "error": close.message(),
        "retryable": close.retryable(),
        "cursors": cursors,
    });
    Bytes::from(format!("data: {body}\n\n"))
}

fn run_filter(request: &Request) -> Result<Option<HashSet<Uuid>>, ApiError> {
    let Some(raw) = query(request, "run_id") else {
        return Ok(None);
    };
    let mut runs = HashSet::new();
    for part in raw
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        let id = run_id(part)
            .map_err(|error| ApiError::bad_request(format!("invalid run_id '{part}': {error}")))?;
        runs.insert(id);
    }
    Ok((!runs.is_empty()).then_some(runs))
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use scarlett_runtime::api_runs::ItemBody;

    use super::*;

    fn subscription(
        granted: Vec<Uuid>,
        project: Option<Uuid>,
        runs: Option<HashSet<Uuid>>,
        positions: HashMap<Uuid, u64>,
        capacity: usize,
    ) -> (
        Subscription,
        mpsc::Receiver<Arc<StreamItem>>,
        oneshot::Receiver<Close>,
    ) {
        let (sender, receiver) = mpsc::channel(capacity);
        let (closed, close_receiver) = oneshot::channel();
        (
            Subscription {
                grants: Grants {
                    access: Access::Local,
                    user: "test".into(),
                    projects: granted.clone(),
                },
                filter: Filter {
                    granted,
                    project,
                    runs,
                },
                positions,
                sender,
                closed,
            },
            receiver,
            close_receiver,
        )
    }

    fn item(run: Uuid, seq: u64) -> StreamItem {
        StreamItem {
            run,
            seq,
            recorded_at: Utc::now(),
            body: ItemBody::Record {
                execution: 0,
                seq,
                origin: "test".into(),
                body: serde_json::json!({"seq": seq}),
            },
        }
    }

    #[test]
    fn filter_limits_projects_and_runs() {
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let other_run = Uuid::new_v4();
        let filter = Filter {
            granted: vec![project, other_project],
            project: Some(project),
            runs: Some(HashSet::from([run])),
        };
        assert_eq!(filter.projects(), vec![project]);
        assert!(filter.allows(project, run));
        assert!(!filter.allows(project, other_run));
        assert!(!filter.allows(other_project, run));
        let foreign = Filter {
            granted: vec![other_project],
            project: Some(project),
            runs: None,
        };
        assert!(foreign.projects().is_empty());
        assert!(!foreign.allows(project, run));
    }

    #[test]
    fn run_created_after_subscribing_is_replayed_from_the_first_event() {
        let project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let (subscriber, mut receiver, _closed) =
            subscription(vec![project], None, None, HashMap::new(), 8);
        let mut state = HubState {
            next_subscriber: 1,
            subscribers: HashMap::from([(1, subscriber)]),
            scan_after: None,
            refreshed_at: tokio::time::Instant::now(),
        };
        assert_eq!(prepare_run(&mut state, project, run, 5), Some(0));
        publish(
            &mut state,
            project,
            vec![
                item(run, 1),
                item(run, 2),
                item(run, 3),
                item(run, 4),
                item(run, 5),
            ],
        );
        let seqs = (0..5)
            .map(|_| receiver.try_recv().expect("replayed event").seq)
            .collect::<Vec<_>>();
        assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
        assert_eq!(state.subscribers[&1].positions[&run], 5);
    }

    #[test]
    fn subscriber_seeded_at_the_head_only_receives_new_events() {
        let project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let (subscriber, mut receiver, _closed) =
            subscription(vec![project], None, None, HashMap::from([(run, 2)]), 8);
        let mut state = HubState {
            next_subscriber: 1,
            subscribers: HashMap::from([(1, subscriber)]),
            scan_after: None,
            refreshed_at: tokio::time::Instant::now(),
        };
        assert_eq!(prepare_run(&mut state, project, run, 5), Some(2));
        publish(
            &mut state,
            project,
            vec![item(run, 3), item(run, 4), item(run, 5)],
        );
        let seqs = (0..3)
            .map(|_| receiver.try_recv().expect("live event").seq)
            .collect::<Vec<_>>();
        assert_eq!(seqs, vec![3, 4, 5]);
    }

    #[test]
    fn prepare_run_does_not_cross_project_or_run_filters() {
        let project = Uuid::new_v4();
        let other_project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let other_run = Uuid::new_v4();
        let (subscription, _rx, _closed) = subscription(
            vec![project],
            None,
            Some(HashSet::from([run])),
            HashMap::new(),
            1,
        );
        let mut state = HubState {
            next_subscriber: 1,
            subscribers: HashMap::from([(1, subscription)]),
            scan_after: None,
            refreshed_at: tokio::time::Instant::now(),
        };
        assert_eq!(prepare_run(&mut state, other_project, run, 9), None);
        assert_eq!(prepare_run(&mut state, project, other_run, 9), None);
        assert!(state.subscribers[&1].positions.is_empty());
    }

    #[tokio::test]
    async fn slow_subscriber_is_removed_with_resume_cursor() {
        let project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let (subscription, mut receiver, closed) =
            subscription(vec![project], None, None, HashMap::new(), 1);
        let mut state = HubState {
            next_subscriber: 1,
            subscribers: HashMap::from([(1, subscription)]),
            scan_after: None,
            refreshed_at: tokio::time::Instant::now(),
        };
        prepare_run(&mut state, project, run, 2);
        publish(&mut state, project, vec![item(run, 1)]);
        publish(&mut state, project, vec![item(run, 2)]);
        assert!(state.subscribers.is_empty());
        assert!(matches!(closed.await, Ok(Close::Slow)));
        assert_eq!(receiver.try_recv().expect("buffered event").seq, 1);
        assert!(receiver.try_recv().is_err());
        let body = error_bytes(Close::Slow, &HashMap::from([(run, 1)]));
        let body = String::from_utf8(body.to_vec()).expect("UTF-8 error frame");
        assert!(body.contains(&api_runs::uuid_to_ulid(run).to_string()));
        assert!(body.contains(":1"));
        assert!(body.contains("\"retryable\":true"));
    }

    #[tokio::test]
    async fn slow_subscriber_receives_nothing_after_the_dropped_event() {
        let project = Uuid::new_v4();
        let run = Uuid::new_v4();
        let (subscription, mut receiver, closed) =
            subscription(vec![project], None, None, HashMap::new(), 1);
        let mut state = HubState {
            next_subscriber: 1,
            subscribers: HashMap::from([(1, subscription)]),
            scan_after: None,
            refreshed_at: tokio::time::Instant::now(),
        };
        prepare_run(&mut state, project, run, 4);
        publish(
            &mut state,
            project,
            vec![item(run, 1), item(run, 2), item(run, 3), item(run, 4)],
        );
        assert!(matches!(closed.await, Ok(Close::Slow)));
        let seqs = std::iter::from_fn(|| receiver.try_recv().ok())
            .map(|item| item.seq)
            .collect::<Vec<_>>();
        assert_eq!(seqs, vec![1]);
        let resume = HashMap::from([(run, 1)]);
        let body = String::from_utf8(error_bytes(Close::Slow, &resume).to_vec())
            .expect("UTF-8 error frame");
        assert!(body.contains("\"retryable\":true"));
    }

    #[tokio::test]
    async fn buffered_frames_are_delivered_before_the_closing_error() {
        use http_body_util::BodyExt;

        let run = Uuid::new_v4();
        let (sender, receiver) = mpsc::channel(4);
        let (closed, close_receiver) = oneshot::channel();
        let hub = Arc::new(Hub {
            pool: sqlx::PgPoolOptions::new()
                .connect_lazy("postgres://localhost/scarlett")
                .unwrap(),
            org: "test".to_owned(),
            state: AsyncMutex::new(HubState {
                next_subscriber: 1,
                subscribers: HashMap::new(),
                scan_after: None,
                refreshed_at: tokio::time::Instant::now(),
            }),
            started: AtomicBool::new(false),
        });
        sender
            .try_send(Arc::new(item(run, 1)))
            .expect("buffered item");
        sender
            .try_send(Arc::new(item(run, 2)))
            .expect("buffered item");
        closed.send(Close::Slow).expect("close signal");
        drop(sender);
        let response = response(
            Client {
                hub,
                id: 1,
                receiver,
                closed: close_receiver,
            },
            None,
        );
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("collect stream")
            .to_bytes();
        let text = String::from_utf8(bytes.to_vec()).expect("UTF-8 stream");
        let frames = text
            .split("\n\n")
            .filter(|frame| !frame.is_empty())
            .collect::<Vec<_>>();
        assert_eq!(frames.len(), 3, "{text}");
        assert!(frames[0].contains("\"stream_seq\":1"), "{text}");
        assert!(frames[1].contains("\"stream_seq\":2"), "{text}");
        assert!(frames[2].contains("\"retryable\":true"), "{text}");
        assert!(frames[2].contains(":2"), "{text}");
    }
}
