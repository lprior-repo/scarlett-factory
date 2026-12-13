use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Datelike as _, SecondsFormat, Utc};
use factory_integration_core::pull_request_contract::{
    CardView, is_open_pull_request_source, is_settled, nullish, pull_request_source_number,
    pull_request_sources, reported_status,
};
use factory_live_sessions::live_runs::LiveRunRegistry;
use serde::Serialize;
use serde_json::{Map, Value};
use sqlx::{PgConnection, PgPool};

use super::factory_board_phase_related::{RelationIndex, is_pull_request};
use super::factory_card_decisions::{CardDecision, waiting_cards};
use super::factory_intake_registry::{RegistryError, ready_registry_snapshot};
use super::factory_mastra_api_agent_controller::Registry;
use super::factory_metrics_storage::{MetricsStorageError, require_seeded_work_among_boards};
use super::factory_projects::is_uuid;
use super::factory_work_item_reads::{WorkItemReadError, project_cards};

const LOCAL: &str = "local";
const WINDOW: usize = 5;
const IDLE: &str = "idle";
const MAX_SESSIONS: i64 = 4_096;
const WORK: &str = "work";
const HOUR_MS: i64 = 3_600_000;

const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";

const NEEDS_ORIGINAL: &str = "SELECT to_regclass('work_items') IS NOT NULL OR EXISTS (\
    SELECT 1 FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
        AND (w.id IS NULL OR (b.board IS DISTINCT FROM 'work' \
            AND b.sessions IS NOT NULL \
            AND b.sessions <> '{}'::jsonb \
            AND b.sessions <> 'null'::jsonb))) OR EXISTS (\
    SELECT 1 FROM factory_work_item_subscriptions WHERE org_id = $1 AND factory_project_id = $2)";

const SESSIONS: &str = "SELECT s.id::text AS id, s.session_id, s.project_repository_id, s.user_id, \
    s.branch, s.title, s.visibility IS NOT DISTINCT FROM 'private' AS private, \
    s.created_at, s.updated_at, \
    s.resources_migrated_at IS NOT NULL AND s.visibility_checked_at IS NOT NULL AS ready \
    FROM source_control_sessions s \
    JOIN factory_project_repositories l ON l.id::text = s.project_repository_id \
    JOIN factory_project_source_control_connections c ON c.id::text = l.connection_id \
    WHERE s.org_id = $1 AND s.factory_project_id = $2 AND c.factory_project_id = $2 \
        AND c.integration_id = ANY($3) \
        AND (s.visibility IS DISTINCT FROM 'private' OR s.user_id = $1) \
    LIMIT $4";

const RAW_SCOPE_STORED: &str = "SELECT EXISTS (SELECT 1 FROM source_control_sessions \
    WHERE org_id = $1 AND factory_project_id = $2) \
    OR EXISTS (SELECT 1 FROM factory_boards WHERE org_id = $1 AND factory_project_id = $2) \
    OR EXISTS (SELECT 1 FROM factory_work_items WHERE org_id = $1 AND factory_project_id = $2)";

pub(super) enum Read {
    Native(String),
    ProjectNotFound,
    InvalidQuery,
    ServerError(&'static str),
    Delegate,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Cards(#[from] WorkItemReadError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error(transparent)]
    Wire(#[from] serde_json::Error),
}

#[derive(sqlx::FromRow)]
struct Session {
    id: String,
    session_id: String,
    project_repository_id: String,
    user_id: String,
    branch: String,
    title: Option<String>,
    private: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    ready: bool,
}

struct Query<'a> {
    sort: Sort,
    group_by: GroupBy,
    owner: OwnerFilter<'a>,
    status: Option<&'a str>,
    updated_hours: Option<i64>,
    source: Option<&'a str>,
    pinned: HashSet<&'a str>,
    open: Option<&'a str>,
    children: bool,
    windows: HashMap<&'a str, usize>,
}

enum Sort {
    Activity,
    Updated,
    Created,
}

enum GroupBy {
    None,
    Board,
    Status,
    Owner,
}

enum OwnerFilter<'a> {
    All,
    Mine,
    User(&'a str),
}

fn query<'a>(pairs: &'a [(Cow<'_, str>, Cow<'_, str>)]) -> Option<Query<'a>> {
    let first = |key| {
        pairs
            .iter()
            .find_map(|(k, v)| (k == key).then_some(v.as_ref()))
    };
    let mut view = Query {
        sort: match first("sort") {
            None | Some("activity") => Sort::Activity,
            Some("updated") => Sort::Updated,
            Some("created") => Sort::Created,
            _ => return None,
        },
        group_by: match first("groupBy") {
            None | Some("none") => GroupBy::None,
            Some("board") => GroupBy::Board,
            Some("status") => GroupBy::Status,
            Some("owner") => GroupBy::Owner,
            _ => return None,
        },
        owner: match first("owner") {
            None | Some("all") => OwnerFilter::All,
            Some("mine") => OwnerFilter::Mine,
            Some(value) => OwnerFilter::User(prefixed(value, "owner:")?),
        },
        status: match first("status") {
            valid @ (None | Some("waiting" | "working" | "initializing" | "idle" | "done")) => {
                valid
            }
            _ => return None,
        },
        updated_hours: match first("updated") {
            None => None,
            Some("24h") => Some(24),
            Some("7d") => Some(168),
            Some("30d") => Some(720),
            _ => return None,
        },
        source: match first("source") {
            valid @ (None | Some("user" | "slack")) => valid,
            Some(value) => {
                prefixed(value, "board:")?;
                Some(value)
            }
        },
        open: first("open"),
        children: first("children").is_some(),
        pinned: HashSet::new(),
        windows: HashMap::new(),
    };
    if view.open.is_some_and(|id| !nonempty_bounded(id))
        || first("children").is_some_and(|value| value != "true")
    {
        return None;
    }
    let mut pin_count = 0;
    for (key, value) in pairs {
        let value = value.as_ref();
        match key.as_ref() {
            "pin" => {
                pin_count += 1;
                if pin_count > 100 || !nonempty_bounded(value) {
                    return None;
                }
                view.pinned.insert(value);
            }
            "window" => {
                let (group, count) = value.rsplit_once(':')?;
                if view.windows.len() == 64
                    || !nonempty_bounded(group)
                    || !matches!(count.as_bytes(), [b'1'..=b'9', ..])
                    || count.len() > 3
                    || !count.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return None;
                }
                let count = count.parse::<usize>().ok()?;
                if count > 500 || view.windows.insert(group, count).is_some() {
                    return None;
                }
            }
            _ => {}
        }
    }
    Some(view)
}

fn nonempty_bounded(value: &str) -> bool {
    !value.is_empty() && value.encode_utf16().take(513).count() <= 512
}

fn prefixed<'a>(value: &'a str, prefix: &str) -> Option<&'a str> {
    let tail = value.strip_prefix(prefix)?;
    (!tail.is_empty()
        && nonempty_bounded(value)
        && !tail.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
    .then_some(tail)
}

pub(super) async fn get(
    pool: &PgPool,
    project_id: &str,
    pairs: &[(Cow<'_, str>, Cow<'_, str>)],
    integrations: &[&str],
    live_runs: &LiveRunRegistry,
    registry: &Registry,
) -> Result<Read, ReadError> {
    if !is_uuid(project_id) {
        return Ok(Read::ProjectNotFound);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(PROJECT_EXISTS)
        .bind(LOCAL)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Ok(Read::ProjectNotFound);
    }
    let Some(view) = query(pairs) else {
        return Ok(Read::InvalidQuery);
    };
    let needs_original: bool = sqlx::query_scalar(NEEDS_ORIGINAL)
        .bind(LOCAL)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if needs_original {
        return Ok(Read::Delegate);
    }
    if project_id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        let stored: bool = sqlx::query_scalar(RAW_SCOPE_STORED)
            .bind(LOCAL)
            .bind(project_id)
            .fetch_one(&mut *tx)
            .await?;
        if !stored {
            tx.commit().await?;
            return Ok(Read::Native(serde_json::to_string(&project_view(
                &[],
                &view,
                Utc::now().timestamp_millis(),
            ))?));
        }
    }
    if !supported_board_scope(&mut tx, project_id).await? {
        return Ok(Read::Delegate);
    }
    let sessions = visible_sessions(&mut tx, project_id, integrations).await?;
    let cards = project_cards(&mut tx, LOCAL, project_id).await?;
    let awaiting = waiting_cards(&mut tx, LOCAL, project_id, CardDecision::AwaitingPerson).await?;
    if sessions.len() > MAX_SESSIONS as usize || sessions.iter().any(|session| !session.supported())
    {
        return Ok(Read::Delegate);
    }
    let running: HashSet<String> = live_runs.active_thread_ids().into_iter().collect();
    let mut parked = HashSet::new();
    for session in &sessions {
        if running.contains(&session.session_id)
            && registry.waiting_for_approval(&session.session_id).await
        {
            parked.insert(session.session_id.as_str());
        }
    }
    let Some(entries) = session_entries(&sessions, &cards, &awaiting, &running, &parked) else {
        return Ok(Read::Delegate);
    };
    tx.commit().await?;
    let now = Utc::now().timestamp_millis();
    Ok(Read::Native(serde_json::to_string(&project_view(
        &entries, &view, now,
    ))?))
}

pub(super) async fn activity(
    pool: &PgPool,
    project_id: &str,
    integrations: &[&str],
) -> Result<Read, ReadError> {
    if !is_uuid(project_id) {
        return Ok(Read::ProjectNotFound);
    }
    if std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run") {
        return Ok(Read::Delegate);
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let exists: bool = sqlx::query_scalar(PROJECT_EXISTS)
        .bind(LOCAL)
        .bind(project_id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Ok(Read::ProjectNotFound);
    }
    if !supported_board_scope(&mut tx, project_id).await? {
        return Ok(Read::Delegate);
    }
    if project_id.bytes().any(|byte| byte.is_ascii_uppercase()) {
        let needs_original: bool = sqlx::query_scalar(NEEDS_ORIGINAL)
            .bind(LOCAL)
            .bind(project_id)
            .fetch_one(&mut *tx)
            .await?;
        if needs_original {
            return Ok(Read::Delegate);
        }
        let stored: bool = sqlx::query_scalar(RAW_SCOPE_STORED)
            .bind(LOCAL)
            .bind(project_id)
            .fetch_one(&mut *tx)
            .await?;
        if !stored {
            tx.commit().await?;
            return Ok(Read::Native(serde_json::to_string(&idle_activity())?));
        }
    }
    let sessions = visible_sessions(&mut tx, project_id, integrations).await?;
    let cards = project_cards(&mut tx, LOCAL, project_id).await?;
    let awaiting = waiting_cards(&mut tx, LOCAL, project_id, CardDecision::AwaitingPerson).await?;
    tx.commit().await?;
    if let Some(message) = null_session_error(&cards) {
        return Ok(Read::ServerError(message));
    }
    let Some(activity) = cold_activity(&sessions, &cards, &awaiting) else {
        return Ok(Read::Delegate);
    };
    Ok(Read::Native(serde_json::to_string(&activity)?))
}

async fn supported_board_scope(
    connection: &mut PgConnection,
    project_id: &str,
) -> Result<bool, ReadError> {
    match require_seeded_work_among_boards(&mut *connection, LOCAL, project_id).await {
        Ok(()) => return Ok(true),
        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
        Err(MetricsStorageError::UnsupportedBoard) => {}
        Err(_) => return Ok(false),
    }
    let Some(registry) = ready_registry_snapshot(connection, LOCAL, project_id).await? else {
        return Ok(false);
    };
    if registry.work.is_some() || registry.retired_review_in_use || !registry.stored.is_empty() {
        return Ok(false);
    }
    Ok(sqlx::query_scalar(
        "SELECT NOT EXISTS (SELECT 1 FROM factory_board_items \
         WHERE org_id = $1 AND factory_project_id = $2)",
    )
    .bind(LOCAL)
    .bind(project_id)
    .fetch_one(connection)
    .await?)
}

async fn visible_sessions(
    connection: &mut PgConnection,
    project_id: &str,
    integrations: &[&str],
) -> Result<Vec<Session>, sqlx::Error> {
    sqlx::query_as(SESSIONS)
        .bind(LOCAL)
        .bind(project_id)
        .bind(integrations)
        .bind(MAX_SESSIONS + 1)
        .fetch_all(connection)
        .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ColdActivity<'a> {
    running_session_ids: [&'a str; 0],
    parked_session_ids: [&'a str; 0],
    card_statuses: BTreeMap<&'a str, &'static str>,
    session_held_card_ids: [&'a str; 0],
    cards: ActivityCounts,
}

#[derive(Serialize)]
struct ActivityCounts {
    working: usize,
    waiting: usize,
}

fn idle_activity<'a>() -> ColdActivity<'a> {
    ColdActivity {
        running_session_ids: [],
        parked_session_ids: [],
        card_statuses: BTreeMap::new(),
        session_held_card_ids: [],
        cards: ActivityCounts {
            working: 0,
            waiting: 0,
        },
    }
}

fn cold_activity<'a>(
    sessions: &[Session],
    cards: &'a [Value],
    awaiting: &HashSet<String>,
) -> Option<ColdActivity<'a>> {
    let placements = cards.iter().try_fold(HashMap::new(), |mut index, card| {
        let id = card.get("id")?.as_str()?;
        let refs = session_refs(card)?;
        if refs.iter().any(|reference| reference.is_null()) {
            return None;
        }
        index.extend(
            refs.iter()
                .filter_map(|reference| reference.get("sessionId")?.as_str())
                .map(|session| (session, id)),
        );
        Some(index)
    })?;
    let card_statuses: BTreeMap<_, _> = sessions
        .iter()
        .filter(|session| session.source() == "board:work")
        .filter_map(|session| placements.get(session.session_id.as_str()).copied())
        .filter(|card| awaiting.contains(*card))
        .map(|card| (card, "waiting"))
        .collect();
    Some(ColdActivity {
        running_session_ids: [],
        parked_session_ids: [],
        session_held_card_ids: [],
        cards: ActivityCounts {
            working: 0,
            waiting: card_statuses.len(),
        },
        card_statuses,
    })
}

fn session_refs(card: &Value) -> Option<Vec<&Value>> {
    match card.get("sessions")? {
        Value::Object(refs) => Some(refs.values().collect()),
        Value::Array(refs) => Some(refs.iter().collect()),
        Value::String(_) | Value::Number(_) | Value::Bool(_) => Some(Vec::new()),
        Value::Null => None,
    }
}

fn has_null_session_ref(card: &Value) -> bool {
    session_refs(card).is_some_and(|refs| refs.iter().any(|reference| reference.is_null()))
}

fn has_null_sessions(card: &Value) -> bool {
    card.get("sessions") == Some(&Value::Null)
}

const NULL_SESSIONS: &str = "Cannot convert undefined or null to object";
const NULL_REF_BRANCH: &str = "Cannot read properties of null (reading 'branch')";
const NULL_REF_STARTED_BY: &str = "Cannot read properties of null (reading 'startedBy')";

fn null_session_error(cards: &[Value]) -> Option<&'static str> {
    if !cards
        .iter()
        .any(|card| has_null_sessions(card) || has_null_session_ref(card))
    {
        return None;
    }
    for card in cards.iter().filter(|card| !is_pull_request(card)) {
        if has_null_sessions(card) {
            return Some(NULL_SESSIONS);
        }
        if has_null_session_ref(card) {
            return Some(NULL_REF_BRANCH);
        }
    }
    let relations = RelationIndex::new(cards, false);
    for (position, card) in cards.iter().enumerate() {
        if has_null_sessions(card) {
            return Some(NULL_SESSIONS);
        }
        if session_refs(card).is_some_and(|refs| refs.is_empty()) {
            continue;
        }
        if has_null_session_ref(card) {
            return Some(NULL_REF_STARTED_BY);
        }
        if change_request_of(card).is_some() {
            continue;
        }
        for related in relations.related_cards(&[position], usize::MAX).0 {
            let related = &cards[related];
            if has_null_sessions(related) {
                return Some(NULL_SESSIONS);
            }
            if has_null_session_ref(related) {
                return Some(NULL_REF_STARTED_BY);
            }
        }
    }
    None
}

impl Session {
    fn supported(&self) -> bool {
        self.ready
            && ascii_collation(&self.user_id)
            && ascii_collation(&self.session_id)
            && [self.created_at, self.updated_at]
                .iter()
                .all(|time| (0..=9_999).contains(&time.year()))
    }

    fn source(&self) -> &'static str {
        if self.branch.starts_with("slack/") {
            "slack"
        } else if self.branch.starts_with("user/") {
            "user"
        } else {
            "board:work"
        }
    }

    fn factory_owner(&self) -> bool {
        self.user_id.starts_with("factory-project:")
    }

    fn wire(&self, pinned: bool) -> Row<'_> {
        let factory = self.source() == "board:work";
        Row {
            session: SessionWire {
                id: &self.id,
                session_id: &self.session_id,
                project_repository_id: &self.project_repository_id,
                user_id: &self.user_id,
                branch: &self.branch,
                title: self.title.as_deref(),
                visibility: if self.private { "private" } else { "org" },
                created_at: iso(self.created_at),
                owner: self.factory_owner().then_some(OwnerProfile {
                    id: &self.user_id,
                    name: "Factory",
                }),
            },
            origin: if factory { "factory" } else { "user" },
            board: factory.then_some(WORK),
            status: IDLE,
            pinned,
            updated_at: iso(self.updated_at),
            card: None,
            pull_request: None,
            item_id: None,
            thread_id: None,
            card_session_ids: None,
            card_status: None,
            child_rows: None,
            phase_label: None,
        }
    }
}

fn ascii_collation(text: &str) -> bool {
    text.bytes()
        .all(|byte| matches!(byte, b'-' | b':' | b'0'..=b'9' | b'a'..=b'z'))
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot<'a> {
    total: usize,
    matching: usize,
    groups: Vec<Group<'a>>,
    boards: &'static [&'static str],
    owners: Vec<Owner<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Group<'a> {
    key: Cow<'a, str>,
    total: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    open_index: Option<usize>,
    rows: Vec<Row<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    session: SessionWire<'a>,
    origin: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    board: Option<&'static str>,
    status: &'static str,
    pinned: bool,
    updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    card: Option<CardWire<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pull_request: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    item_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    card_session_ids: Option<Vec<&'a str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    card_status: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    child_rows: Option<Vec<Row<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase_label: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CardWire<'a> {
    id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    work_item_url: Option<Option<&'a str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_source: Option<Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionWire<'a> {
    id: &'a str,
    session_id: &'a str,
    project_repository_id: &'a str,
    user_id: &'a str,
    branch: &'a str,
    title: Option<&'a str>,
    visibility: &'static str,
    created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<OwnerProfile<'a>>,
}

#[derive(Serialize)]
struct OwnerProfile<'a> {
    id: &'a str,
    name: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Owner<'a> {
    user_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'static str>,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum GroupKey<'a> {
    Fixed(&'static str),
    Status(&'static str),
    Owner(&'a str),
}

impl GroupKey<'_> {
    fn wire(self) -> Cow<'static, str> {
        match self {
            Self::Fixed(key) => Cow::Borrowed(key),
            Self::Status(status) => Cow::Owned(format!("status:{status}")),
            Self::Owner(id) => Cow::Owned(format!("owner:{id}")),
        }
    }
}

impl Query<'_> {
    fn matches(&self, session: &Session, status: &str, updated: i64, cutoff: Option<i64>) -> bool {
        let owner = match self.owner {
            OwnerFilter::All => true,
            OwnerFilter::Mine => session.user_id == LOCAL,
            OwnerFilter::User(id) => session.user_id == id,
        };
        owner
            && self.source.is_none_or(|source| session.source() == source)
            && self.status.is_none_or(|wanted| wanted == status)
            && cutoff.is_none_or(|min| updated >= min)
    }

    fn order(&self, a: &Unit<'_>, b: &Unit<'_>) -> std::cmp::Ordering {
        let key = |unit: &Unit<'_>| match self.sort {
            Sort::Created => unit.lead.session.created_at.timestamp_millis(),
            Sort::Activity | Sort::Updated => unit.updated,
        };
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| match self.sort {
                Sort::Activity => activity_rank(a.status).cmp(&activity_rank(b.status)),
                Sort::Updated | Sort::Created => std::cmp::Ordering::Equal,
            })
            .then_with(|| key(b).cmp(&key(a)))
            .then_with(|| b.lead.session.session_id.cmp(&a.lead.session.session_id))
    }

    fn group_key<'a>(&self, session: &'a Session, status: &'static str) -> GroupKey<'a> {
        match self.group_by {
            GroupBy::None => GroupKey::Fixed("all"),
            GroupBy::Board => GroupKey::Fixed(session.source()),
            GroupBy::Status => GroupKey::Status(status),
            GroupBy::Owner => GroupKey::Owner(&session.user_id),
        }
    }
}

struct CardLink<'a> {
    value: &'a Value,
    id: &'a str,
    thread_id: &'a str,
    lead: bool,
    rank: i64,
    phase_label: Option<String>,
    pull_request: Option<Value>,
}

struct Entry<'a> {
    session: &'a Session,
    status: &'static str,
    card: Option<CardLink<'a>>,
}

impl<'a> Entry<'a> {
    fn lead(&self) -> bool {
        self.card.as_ref().is_none_or(|link| link.lead)
    }

    fn wire(&self, pinned: bool) -> Row<'a> {
        let session: &'a Session = self.session;
        let mut row = session.wire(pinned);
        row.status = self.status;
        if let Some(link) = &self.card {
            let card = link.value;
            if let Some(updated) = card.get("updatedAt").and_then(Value::as_str) {
                row.updated_at = updated.to_owned();
            }
            row.card = Some(CardWire {
                id: link.id,
                title: card.pointer("/workItem/title").and_then(Value::as_str),
                work_item_url: card.pointer("/workItem/url").map(Value::as_str),
                external_source: card.get("externalSource").map(|source| {
                    if source.is_null() {
                        return Value::Null;
                    }
                    ["integrationId", "type", "externalId", "workspaceId", "url"]
                        .into_iter()
                        .filter_map(|key| Some((key.to_owned(), source.get(key)?.clone())))
                        .collect()
                }),
            });
            row.pull_request = link.pull_request.clone();
            row.item_id = Some(link.id);
            row.thread_id = Some(link.thread_id);
        }
        row
    }
}

const WORK_TERMINAL: [&str; 2] = ["done", "canceled"];

fn settled(card: &Value) -> bool {
    card.get("stages")
        .and_then(Value::as_array)
        .is_some_and(|stages| {
            stages.iter().any(|stage| {
                stage
                    .as_str()
                    .is_some_and(|key| WORK_TERMINAL.contains(&key))
            })
        })
}

fn change_request_of(card: &Value) -> Option<Value> {
    let view = CardView {
        metadata: &card["metadata"],
        work_item: &card["workItem"],
    };
    let sources = pull_request_sources(&view);
    let own = is_pull_request(card);
    let source = if own {
        sources.first()
    } else {
        view.metadata["openPullRequestNumber"]
            .as_f64()
            .and_then(|number| {
                sources
                    .iter()
                    .find(|s| pull_request_source_number(s).map(|n| n as f64) == Some(number))
            })
            .or_else(|| sources.iter().rfind(|s| is_open_pull_request_source(s)))
            .or_else(|| sources.last())
    };
    let (gitlab, url, metadata, state, number, synced) = if let Some(source) = source {
        (
            source["provider"] == "gitlab",
            source.get("url"),
            &source["metadata"],
            source.get("state"),
            pull_request_source_number(source),
            source["syncedAt"].as_str(),
        )
    } else if own {
        let item = view.work_item;
        let metadata = if item.is_object() && item["provider"] != "factory" {
            &item["metadata"]
        } else {
            view.metadata
        };
        let gitlab = card["externalSource"]["integrationId"] == "gitlab";
        let number = if gitlab {
            metadata["gitlabMergeRequestIid"]
                .as_f64()
                .filter(|n| *n <= 9_007_199_254_740_991.0)
        } else {
            nullish(metadata.get("githubPullRequestNumber"))
                .or_else(|| metadata.get("number"))
                .and_then(Value::as_f64)
        }
        .filter(|n| n.fract() == 0.0 && *n > 0.0)
        .map(|n| n as i64);
        (
            gitlab,
            nullish(item.get("url")).or_else(|| card.pointer("/externalSource/url")),
            metadata,
            item.get("state"),
            number,
            None,
        )
    } else {
        return None;
    };
    let mut change = Value::Object(Map::new());
    if let Some(url) = nullish(url) {
        change["url"] = url.clone();
    }
    change["provider"] = if gitlab { "gitlab" } else { "github" }.into();
    if let Some(number) = number {
        change["number"] = number.into();
    }
    if let Some(status) = reported_status(state, metadata) {
        change["status"] = status.into();
    }
    change["draft"] = (metadata["draft"] == true).into();
    if let Some(time) = synced.and_then(|s| DateTime::parse_from_rfc3339(s).ok()) {
        change["syncedAt"] = time.timestamp_millis().into();
    }
    Some(change)
}

fn pull_request_for_card(
    cards: &[Value],
    position: usize,
    relations: &RelationIndex<'_>,
) -> Option<Value> {
    change_request_of(&cards[position]).or_else(|| {
        relations
            .related_cards(&[position], usize::MAX)
            .0
            .into_iter()
            .map(|i| &cards[i])
            .filter(|card| is_pull_request(card))
            .filter_map(|card| {
                Some((
                    card,
                    DateTime::parse_from_rfc3339(card["updatedAt"].as_str()?).ok()?,
                ))
            })
            .min_by_key(|(_, time)| std::cmp::Reverse(*time))
            .and_then(|(card, _)| change_request_of(card))
    })
}

fn card_lead<'a>(
    card: &Value,
    sessions: &'a Map<String, Value>,
    column: &str,
) -> Option<SessionRef<'a>> {
    if let Some(context) = visited_contexts(card, sessions, column).first() {
        return context_session(sessions, context);
    }
    ["triage", "plan", "work", "review", "chat"]
        .iter()
        .find_map(|key| sessions.get(*key).and_then(session_ref))
        .or_else(|| sessions.values().next().and_then(session_ref))
}

struct Lane<'a> {
    lead: &'a str,
    contexts: HashMap<&'a str, (usize, String)>,
    len: usize,
}

fn card_lane(card: &Value) -> Option<Lane<'_>> {
    let sessions = card_sessions(card)?;
    let column = card
        .get("stages")
        .and_then(Value::as_array)
        .and_then(|stages| stages.first())
        .and_then(Value::as_str)
        .unwrap_or_default();
    let lead = card_lead(card, sessions, column)?;
    let contexts = card_context_sessions(card, column)?;
    let len = contexts.len();
    let contexts = contexts
        .into_iter()
        .enumerate()
        .map(|(pos, context)| (context.reference.session_id, (pos, context.label)))
        .collect();
    Some(Lane {
        lead: lead.session_id,
        contexts,
        len,
    })
}

fn session_entries<'a>(
    sessions: &'a [Session],
    cards: &'a [Value],
    awaiting: &HashSet<String>,
    running: &HashSet<String>,
    parked: &HashSet<&str>,
) -> Option<Vec<Entry<'a>>> {
    let placements = card_session_index(cards)?;
    let relations = RelationIndex::new(cards, false);
    let lanes = cards
        .iter()
        .enumerate()
        .map(|(position, card)| Some((card.get("id")?.as_str()?, (position, card_lane(card)))))
        .collect::<Option<HashMap<_, _>>>()?;
    let mut entries = Vec::with_capacity(sessions.len());
    for session in sessions {
        let placed = (session.source() == "board:work")
            .then(|| placements.get(session.session_id.as_str()).copied())
            .flatten();
        let Some((id, thread_id)) = placed else {
            entries.push(Entry {
                session,
                status: session_status(
                    running.contains(&session.session_id),
                    parked.contains(session.session_id.as_str()),
                    false,
                    false,
                ),
                card: None,
            });
            continue;
        };
        let (position, lane) = lanes.get(id)?;
        let value = &cards[*position];
        let pull_request = pull_request_for_card(cards, *position, &relations);
        let lane = lane.as_ref()?;
        let lead = session.session_id.as_str() == lane.lead;
        let (rank, phase_label) = match lane.contexts.get(session.session_id.as_str()) {
            Some((pos, label)) if !lead => (*pos as i64, Some(label.clone())),
            _ if lead => (-1, None),
            _ => (lane.len as i64, None),
        };
        let status = session_status(
            running.contains(&session.session_id) || running.contains(thread_id),
            parked.contains(session.session_id.as_str()) || parked.contains(thread_id),
            awaiting.contains(id),
            settled(value)
                || is_settled(pull_request.as_ref().and_then(|pr| pr["status"].as_str())),
        );
        entries.push(Entry {
            session,
            status,
            card: Some(CardLink {
                value,
                id,
                thread_id,
                lead,
                rank,
                phase_label,
                pull_request,
            }),
        });
    }
    Some(entries)
}

fn session_status(running: bool, parked: bool, awaiting: bool, is_settled: bool) -> &'static str {
    if parked || awaiting {
        "waiting"
    } else if running {
        "working"
    } else if is_settled {
        "done"
    } else {
        IDLE
    }
}

struct Unit<'a> {
    lead: &'a Entry<'a>,
    members: Vec<(&'a Entry<'a>, bool)>,
    children: Vec<(&'a Entry<'a>, bool)>,
    status: &'static str,
    pinned: bool,
    updated: i64,
    matches: bool,
}

impl<'a> Unit<'a> {
    fn new(entries: Vec<&'a Entry<'a>>, query: &Query<'_>, cutoff: Option<i64>) -> Self {
        let lead = entries
            .iter()
            .copied()
            .find(|entry| entry.lead())
            .unwrap_or(entries[0]);
        let members: Vec<(&'a Entry<'a>, bool)> = entries
            .iter()
            .map(|&entry| {
                (
                    entry,
                    query.pinned.contains(entry.session.session_id.as_str()),
                )
            })
            .collect();
        let status = card_status(lead.status, entries.iter().map(|entry| entry.status));
        let updated = entries
            .iter()
            .find_map(|entry| entry.card.as_ref())
            .and_then(|link| link.value.get("updatedAt")?.as_str())
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map_or(lead.session.updated_at.timestamp_millis(), |time| {
                time.timestamp_millis()
            });
        let (pinned, children, matches) = if query.children {
            let mut children: Vec<(&'a Entry<'a>, bool)> = members
                .iter()
                .copied()
                .filter(|(entry, _)| {
                    !entry.lead() && query.matches(entry.session, entry.status, updated, cutoff)
                })
                .collect();
            children.sort_by_key(|(entry, _)| entry.card.as_ref().map_or(0, |link| link.rank));
            let matches =
                query.matches(lead.session, lead.status, updated, cutoff) || !children.is_empty();
            (
                query.pinned.contains(lead.session.session_id.as_str()),
                children,
                matches,
            )
        } else {
            let pinned = members.iter().any(|(_, pinned)| *pinned);
            let matches = query.matches(lead.session, status, updated, cutoff);
            (pinned, Vec::new(), matches)
        };
        Self {
            lead,
            members,
            children,
            status,
            pinned,
            updated,
            matches,
        }
    }

    fn holds(&self, session_id: Option<&str>, children: bool) -> bool {
        session_id.is_some_and(|id| {
            if children {
                self.lead.session.session_id == id
                    || self
                        .children
                        .iter()
                        .any(|(entry, _)| entry.session.session_id == id)
            } else {
                self.members
                    .iter()
                    .any(|(entry, _)| entry.session.session_id == id)
            }
        })
    }

    fn wire(&self, children: bool) -> Row<'a> {
        let mut row = self.lead.wire(self.pinned);
        row.status = if children {
            self.lead.status
        } else {
            self.status
        };
        if self.members.len() > 1 {
            if children {
                row.card_status = Some(self.status);
                row.child_rows = Some(
                    self.children
                        .iter()
                        .map(|&(entry, pinned)| {
                            let mut child = entry.wire(pinned);
                            child.phase_label = entry
                                .card
                                .as_ref()
                                .and_then(|link| link.phase_label.clone());
                            child
                        })
                        .collect(),
                );
            } else {
                row.card_session_ids = Some(
                    self.members
                        .iter()
                        .map(|(entry, _)| entry.session.session_id.as_str())
                        .collect(),
                );
            }
        }
        row
    }
}

fn card_status(lead: &'static str, statuses: impl Iterator<Item = &'static str>) -> &'static str {
    let mut waiting = false;
    let mut working = false;
    for status in statuses {
        waiting |= status == "waiting";
        working |= status == "working";
    }
    if waiting {
        "waiting"
    } else if working {
        "working"
    } else {
        lead
    }
}

fn activity_rank(status: &str) -> u8 {
    match status {
        "waiting" | "working" => 0,
        "done" => 2,
        _ => 1,
    }
}

fn project_view<'a>(entries: &'a [Entry<'a>], query: &Query<'_>, now: i64) -> Snapshot<'a> {
    let mut cards: Vec<Vec<&'a Entry<'a>>> = Vec::new();
    let mut by_card: HashMap<&str, usize> = HashMap::new();
    for entry in entries {
        match entry.card.as_ref() {
            None => cards.push(vec![entry]),
            Some(link) => match by_card.entry(link.id) {
                std::collections::hash_map::Entry::Occupied(slot) => {
                    cards[*slot.get()].push(entry);
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(cards.len());
                    cards.push(vec![entry]);
                }
            },
        }
    }
    let cutoff = query.updated_hours.map(|hours| now - hours * HOUR_MS);
    let units: Vec<Unit<'a>> = cards
        .into_iter()
        .map(|members| Unit::new(members, query, cutoff))
        .collect();

    let mut any_factory = false;
    let mut owners = BTreeSet::new();
    for unit in &units {
        let session = unit.lead.session;
        any_factory |= session.source() == "board:work";
        owners.insert((session.user_id.as_str(), session.factory_owner()));
    }

    let mut matching: Vec<&Unit<'a>> = units.iter().filter(|unit| unit.matches).collect();
    let matching_count = matching.len();
    matching.sort_unstable_by(|a, b| query.order(a, b));

    let mut order: Vec<GroupKey<'a>> = Vec::new();
    let mut by_group: HashMap<GroupKey<'a>, Vec<&Unit<'a>>> = HashMap::new();
    for unit in matching {
        let key = query.group_key(unit.lead.session, unit.status);
        by_group
            .entry(key)
            .or_insert_with(|| {
                order.push(key);
                Vec::new()
            })
            .push(unit);
    }
    let groups = order
        .into_iter()
        .map(|key| {
            let members = by_group.remove(&key).unwrap_or_default();
            let name = key.wire();
            let limit = query.windows.get(name.as_ref()).copied().unwrap_or(WINDOW);
            let open_index = members
                .iter()
                .position(|unit| unit.holds(query.open, query.children));
            let rows: Vec<Row<'a>> = match open_index {
                Some(index) if index >= limit => members
                    .iter()
                    .take(limit)
                    .copied()
                    .chain(std::iter::once(members[index]))
                    .map(|unit| unit.wire(query.children))
                    .collect(),
                _ => members
                    .iter()
                    .take(limit)
                    .map(|unit| unit.wire(query.children))
                    .collect(),
            };
            Group {
                key: name,
                total: members.len(),
                open_index,
                rows,
            }
        })
        .collect();

    Snapshot {
        total: units.len(),
        matching: matching_count,
        groups,
        boards: if any_factory { &[WORK] } else { &[] },
        owners: owners
            .into_iter()
            .map(|(user_id, factory)| Owner {
                user_id,
                name: factory.then_some("Factory"),
            })
            .collect(),
    }
}

#[derive(Clone, Copy)]
struct Phase {
    id: &'static str,
    context: &'static str,
    name: &'static str,
}

const WORK_PHASES: [Phase; 3] = [
    Phase {
        id: "planning",
        context: "work",
        name: "Planning",
    },
    Phase {
        id: "execute",
        context: "work",
        name: "Building",
    },
    Phase {
        id: "pr-review",
        context: "review",
        name: "Review",
    },
];

#[derive(Clone, Copy, PartialEq, Eq)]
struct SessionRef<'a> {
    session_id: &'a str,
    thread_id: &'a str,
}

struct CardContextSession<'a> {
    label: String,
    reference: SessionRef<'a>,
}

fn card_sessions(card: &Value) -> Option<&Map<String, Value>> {
    card.get("sessions")?.as_object()
}

fn session_ref(value: &Value) -> Option<SessionRef<'_>> {
    Some(SessionRef {
        session_id: value.get("sessionId")?.as_str()?,
        thread_id: value.get("threadId")?.as_str()?,
    })
}

fn context_session<'a>(sessions: &'a Map<String, Value>, context: &str) -> Option<SessionRef<'a>> {
    let legacy_planner = context == "work";
    let value = sessions
        .get(context)
        .or_else(|| legacy_planner.then(|| sessions.get("plan")).flatten())?;
    session_ref(value)
}

fn context_label(context: &str) -> String {
    let named: Vec<&Phase> = WORK_PHASES
        .iter()
        .filter(|phase| phase.context == context)
        .collect();
    if let [only] = named.as_slice() {
        return only.name.to_owned();
    }
    let known = match context {
        "triage" => Some("Triage"),
        "work" => Some("Work"),
        "review" => Some("Review"),
        "plan" => Some("Planning"),
        "chat" => Some("Chat"),
        _ => None,
    };
    known.map_or_else(|| capitalize(context), str::to_owned)
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn visited_contexts(
    card: &Value,
    sessions: &Map<String, Value>,
    column_stage: &str,
) -> Vec<&'static str> {
    let history = card
        .get("stageHistory")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let stages = std::iter::once(column_stage).chain(
        history
            .iter()
            .rev()
            .filter_map(|entry| entry.get("stage")?.as_str()),
    );
    let mut contexts: Vec<&'static str> = Vec::new();
    for stage in stages {
        let Some(context) = WORK_PHASES
            .iter()
            .find(|phase| phase.id == stage)
            .map(|phase| phase.context)
        else {
            continue;
        };
        if !contexts.contains(&context) && context_session(sessions, context).is_some() {
            contexts.push(context);
        }
    }
    contexts
}

fn card_context_sessions<'a>(
    card: &'a Value,
    column_stage: &str,
) -> Option<Vec<CardContextSession<'a>>> {
    let sessions = card_sessions(card)?;
    let mut order: Vec<&'a str> = visited_contexts(card, sessions, column_stage);
    for key in sessions.keys() {
        if !order.contains(&key.as_str()) {
            order.push(key);
        }
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for context in order {
        let Some(reference) = context_session(sessions, context) else {
            continue;
        };
        if !seen.insert((reference.session_id, reference.thread_id)) {
            continue;
        }
        out.push(CardContextSession {
            label: context_label(context),
            reference,
        });
    }
    Some(out)
}

fn card_session_index(cards: &[Value]) -> Option<HashMap<&str, (&str, &str)>> {
    let mut index: HashMap<&str, (&str, &str)> = HashMap::new();
    for card in cards {
        let id = card.get("id")?.as_str()?;
        let sessions = match card.get("sessions") {
            Some(Value::Object(sessions)) => sessions,
            Some(Value::Null) | None => continue,
            _ => return None,
        };
        let (plan, others): (Vec<_>, Vec<_>) =
            sessions.iter().partition(|(key, _)| key.as_str() == "plan");
        for (_, value) in others.into_iter().chain(plan) {
            let reference = session_ref(value)?;
            match index.entry(reference.session_id) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert((id, reference.thread_id));
                }
                std::collections::hash_map::Entry::Occupied(slot) => {
                    if slot.get().0 != id {
                        return None;
                    }
                }
            }
        }
    }
    Some(index)
}

#[cfg(test)]
mod card_session_tests {
    use serde_json::json;

    use super::*;

    fn session() -> Session {
        let at = DateTime::from_timestamp(0, 0).expect("timestamp");
        Session {
            id: "row".to_owned(),
            session_id: "session".to_owned(),
            project_repository_id: "link".to_owned(),
            user_id: LOCAL.to_owned(),
            branch: "factory/work-1".to_owned(),
            title: None,
            private: false,
            created_at: at,
            updated_at: at,
            ready: true,
        }
    }

    #[test]
    fn legacy_plan_session_serves_the_work_context() {
        let card = json!({
            "id": "c1",
            "stageHistory": [],
            "sessions": {"plan": {"sessionId": "p", "threadId": "tp"}}
        });
        let contexts = card_context_sessions(&card, "planning").expect("sessions");
        assert_eq!(contexts.len(), 1);
        assert_eq!(contexts[0].label, "Work");
        assert_eq!(contexts[0].reference.session_id, "p");
        assert_eq!(contexts[0].reference.thread_id, "tp");
    }

    #[test]
    fn current_then_visited_contexts_order_the_card_sessions() {
        let card = json!({
            "id": "c1",
            "stageHistory": [{"stage": "planning"}],
            "sessions": {
                "work": {"sessionId": "w", "threadId": "tw"},
                "review": {"sessionId": "r", "threadId": "tr"}
            }
        });
        let contexts = card_context_sessions(&card, "pr-review").expect("sessions");
        let order: Vec<(&str, &str)> = contexts
            .iter()
            .map(|c| (c.label.as_str(), c.reference.session_id))
            .collect();
        assert_eq!(order, [("Review", "r"), ("Work", "w")]);
    }

    #[test]
    fn work_thread_wins_over_plan_for_one_session() {
        let cards = [json!({
            "id": "c1",
            "sessions": {
                "plan": {"sessionId": "s", "threadId": "t1"},
                "work": {"sessionId": "s", "threadId": "t2"}
            }
        })];
        let index = card_session_index(&cards).expect("index");
        assert_eq!(index.get("s"), Some(&("c1", "t2")));
    }

    #[test]
    fn session_filed_under_two_cards_delegates() {
        let cards = [
            json!({"id": "c1", "sessions": {"work": {"sessionId": "s", "threadId": "t"}}}),
            json!({"id": "c2", "sessions": {"work": {"sessionId": "s", "threadId": "t"}}}),
        ];
        assert!(card_session_index(&cards).is_none());
    }

    #[test]
    fn cards_without_sessions_do_not_block_other_session_rows() {
        let cards = [
            json!({"id": "empty", "sessions": {}}),
            json!({"id": "missing"}),
            json!({"id": "null", "sessions": null}),
            json!({"id": "active", "sessions": {"work": {"sessionId": "s", "threadId": "t"}}}),
        ];
        let index = card_session_index(&cards).expect("session index");
        assert_eq!(index.get("s"), Some(&("active", "t")));
    }

    #[test]
    fn sessionless_cards_do_not_delegate() {
        let cards = [
            json!({"id": "c1", "stages": ["intake"], "sessions": {}}),
            json!({
                "id": "c2",
                "stages": ["canceled"],
                "externalSource": {"integrationId":"github", "type":"pull-request"},
                "workItem": {"sources": []},
                "sessions": {}
            }),
        ];
        let entries = session_entries(
            &[],
            &cards,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        )
        .expect("entries");
        assert!(entries.is_empty());
    }

    #[test]
    fn attached_pull_request_is_in_the_session_row_and_settles_it() {
        let session = session();
        let cards = [json!({
            "id": "work-1",
            "stages": ["pr-review"],
            "stageHistory": [],
            "updatedAt": "2026-12-01T00:00:00.000Z",
            "metadata": {"openPullRequestNumber": 42},
            "externalSource": {
                "integrationId": "github",
                "type": "issue",
                "url": "https://github.com/acme/app/issues/7"
            },
            "workItem": {
                "title": "Review change",
                "url": "https://github.com/acme/app/issues/7",
                "sources": [{
                    "sourceType": "pull-request",
                    "provider": "github",
                    "externalId": "pull-request:42",
                    "url": "https://github.com/acme/app/pull/42",
                    "state": "merged",
                    "metadata": {"githubPullRequestNumber": 42, "merged": true, "draft": true},
                    "syncedAt": "2026-12-01T01:02:03.000Z"
                }]
            },
            "sessions": {"work": {"sessionId": "session", "threadId": "thread"}}
        })];
        let entries = session_entries(
            std::slice::from_ref(&session),
            &cards,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        )
        .expect("entries");
        assert_eq!(entries[0].status, "done");
        let row = serde_json::to_value(entries[0].wire(false)).expect("row JSON");
        assert_eq!(
            row["pullRequest"],
            json!({
                "url": "https://github.com/acme/app/pull/42",
                "provider": "github",
                "number": 42,
                "status": "merged",
                "draft": true,
                "syncedAt": 1_796_086_923_000i64
            })
        );
    }

    #[test]
    fn related_pull_request_is_shown_on_the_work_card() {
        let session = session();
        let cards = [
            json!({
                "id": "work-1",
                "stages": ["building"],
                "stageHistory": [],
                "updatedAt": "2026-12-01T00:00:00.000Z",
                "externalSource": {"integrationId":"github", "type":"issue"},
                "workItem": {"sources": []},
                "sessions": {"work": {
                    "sessionId": "session",
                    "threadId": "thread",
                    "branch": "feature/change"
                }}
            }),
            json!({
                "id": "pr-1",
                "stages": ["pr-review"],
                "stageHistory": [],
                "updatedAt": "2026-12-02T00:00:00.000Z",
                "externalSource": {"integrationId":"github", "type":"pull-request"},
                "workItem": {
                    "metadata": {"headBranch":"feature/change"},
                    "sources": [{
                        "sourceType":"pull-request",
                        "provider":"github",
                        "externalId":"pull-request:42",
                        "url":"https://github.com/acme/app/pull/42",
                        "state":"open",
                        "metadata":{"githubPullRequestNumber":42}
                    }]
                },
                "sessions": {}
            }),
        ];
        let entries = session_entries(
            std::slice::from_ref(&session),
            &cards,
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
        )
        .expect("entries");
        let row = serde_json::to_value(entries[0].wire(false)).expect("row JSON");
        assert_eq!(row["pullRequest"]["number"], json!(42));
        assert_eq!(row["pullRequest"]["status"], json!("open"));
    }
}

#[cfg(test)]
mod live_status_tests {
    use super::*;

    fn session() -> Session {
        let at = DateTime::from_timestamp(0, 0).expect("timestamp");
        Session {
            id: "row".to_owned(),
            session_id: "session".to_owned(),
            project_repository_id: "link".to_owned(),
            user_id: LOCAL.to_owned(),
            branch: "factory/run".to_owned(),
            title: None,
            private: false,
            created_at: at,
            updated_at: at,
            ready: true,
        }
    }

    #[test]
    fn approval_waiting_overrides_running_and_running_overrides_idle_or_done() {
        assert_eq!(session_status(true, true, false, false), "waiting");
        assert_eq!(session_status(true, false, true, false), "waiting");
        assert_eq!(session_status(true, false, false, true), "working");
        assert_eq!(session_status(false, false, false, false), "idle");
        assert_eq!(session_status(false, false, false, true), "done");
    }

    #[test]
    fn status_filter_and_group_use_the_live_row_status() {
        let row = session();
        let pairs = [(Cow::Borrowed("groupBy"), Cow::Borrowed("status"))];
        let view = query(&pairs).expect("query");
        assert_eq!(view.group_key(&row, "working").wire(), "status:working");
        assert_eq!(view.group_key(&row, "waiting").wire(), "status:waiting");
        let waiting =
            query(&[(Cow::Borrowed("status"), Cow::Borrowed("waiting"))]).expect("waiting filter");
        assert!(waiting.matches(&row, "waiting", 0, None));
        assert!(!waiting.matches(&row, "working", 0, None));
    }
}
