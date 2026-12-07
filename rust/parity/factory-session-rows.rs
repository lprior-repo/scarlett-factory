//! Project sidebar and card activity for the explicitly quiescent Factory lab.
//! Active runs and parked sessions live in the controller, not PostgreSQL.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Datelike as _, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

use super::factory_card_decisions::{CardDecision, waiting_cards};
use super::factory_metrics_storage::{MetricsStorageError, require_seeded_work};
use super::factory_projects::is_uuid;
use super::factory_work_item_reads::{WorkItemReadError, project_cards};

const LOCAL: &str = "local";
const MAX_SESSIONS: i64 = 4_096;
const WINDOW: usize = 5;
const IDLE: &str = "idle";
const WORK: &str = "work";
const HOUR_MS: i64 = 3_600_000;

const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";

// Legacy work-item migration, card attachment, and follows belong to the original.
// listShared joins the whole collection even if nothing in the view is card-backed.
const NEEDS_ORIGINAL: &str = "SELECT to_regclass('work_items') IS NOT NULL OR EXISTS (\
    SELECT 1 FROM factory_board_items b \
    LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
        AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 \
        AND (w.id IS NULL OR b.board IS DISTINCT FROM 'work' \
            OR b.sessions::jsonb IS DISTINCT FROM '{}'::jsonb)) OR EXISTS (\
    SELECT 1 FROM factory_work_item_subscriptions WHERE org_id = $1 AND factory_project_id = $2)";

// Project membership uses the original text scope and primary repository link. The connection
// filters by integration, but the linked installation and repository are not read here.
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

// Uppercase project ids match the project row but no scoped rows, so only stored raw-text rows need the original.
const RAW_SCOPE_STORED: &str = "SELECT EXISTS (SELECT 1 FROM source_control_sessions \
    WHERE org_id = $1 AND factory_project_id = $2) \
    OR EXISTS (SELECT 1 FROM factory_boards WHERE org_id = $1 AND factory_project_id = $2) \
    OR EXISTS (SELECT 1 FROM factory_work_items WHERE org_id = $1 AND factory_project_id = $2)";

pub(super) enum Read {
    Native(String),
    ProjectNotFound,
    InvalidQuery,
    Delegate,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Cards(#[from] WorkItemReadError),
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
    // Hono takes the first occurrence of each scalar; only pin/window are repeatable.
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
        // The project lookup is UUID-typed, but every read below is scoped by the raw text.
        // Nothing stored under an uppercase scope means the original renders the empty view.
        let stored: bool = sqlx::query_scalar(RAW_SCOPE_STORED)
            .bind(LOCAL)
            .bind(project_id)
            .fetch_one(&mut *tx)
            .await?;
        if stored {
            return Ok(Read::Delegate);
        }
        tx.commit().await?;
        return Ok(Read::Native(serde_json::to_string(&project_view(
            &[],
            &view,
            Utc::now().timestamp_millis(),
        ))?));
    }
    match require_seeded_work(&mut *tx, LOCAL, project_id).await {
        Ok(()) => {}
        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
        Err(_) => return Ok(Read::Delegate),
    }
    let sessions = visible_sessions(&mut tx, project_id, integrations).await?;
    tx.commit().await?;
    if sessions.len() > MAX_SESSIONS as usize || sessions.iter().any(|session| !session.supported())
    {
        return Ok(Read::Delegate);
    }
    let now = Utc::now().timestamp_millis();
    Ok(Read::Native(serde_json::to_string(&project_view(
        &sessions, &view, now,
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
    if project_id.bytes().any(|byte| byte.is_ascii_uppercase())
        || std::env::var("MASTRA_FACTORY_WORK_ITEM_SPLIT").as_deref() == Ok("dry-run")
    {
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
    match require_seeded_work(&mut *tx, LOCAL, project_id).await {
        Ok(()) => {}
        Err(MetricsStorageError::Sql(error)) => return Err(error.into()),
        Err(_) => return Ok(Read::Delegate),
    }
    let sessions = visible_sessions(&mut tx, project_id, integrations).await?;
    if sessions.len() > MAX_SESSIONS as usize || sessions.iter().any(|session| !session.ready) {
        return Ok(Read::Delegate);
    }
    let Some(cards) = project_cards(&mut tx, LOCAL, project_id).await? else {
        return Ok(Read::Delegate);
    };
    let awaiting = waiting_cards(&mut tx, LOCAL, project_id, CardDecision::AwaitingPerson).await?;
    tx.commit().await?;
    let Some(activity) = cold_activity(&sessions, &cards, &awaiting) else {
        return Ok(Read::Delegate);
    };
    Ok(Read::Native(serde_json::to_string(&activity)?))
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

fn cold_activity<'a>(
    sessions: &[Session],
    cards: &'a [Value],
    awaiting: &HashSet<String>,
) -> Option<ColdActivity<'a>> {
    // The original indexes newest-first and replaces double attachments with the last card.
    // Index even cards without a decision before filtering, since one can own that session.
    let placements = cards.iter().try_fold(HashMap::new(), |mut index, card| {
        let id = card.get("id")?.as_str()?;
        let refs = card.get("sessions")?.as_object()?;
        if refs.values().any(Value::is_null) {
            return None;
        }
        index.extend(
            refs.values()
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
    // In a quiescent controller only a waiting decision can surface a card.
    // A decision awaiting a person does not itself hold a session.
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
        }
    }
}

// The oracle's default en-US localeCompare has ascending byte order on this subset
// (hyphen, colon, digits, lower-case letters). Delegate any other identifier alphabet.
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
    Owner(&'a str),
}

impl GroupKey<'_> {
    fn wire(self) -> Cow<'static, str> {
        match self {
            Self::Fixed(key) => Cow::Borrowed(key),
            Self::Owner(id) => Cow::Owned(format!("owner:{id}")),
        }
    }
}

impl Query<'_> {
    fn matches(&self, session: &Session, cutoff: Option<i64>) -> bool {
        let owner = match self.owner {
            OwnerFilter::All => true,
            OwnerFilter::Mine => session.user_id == LOCAL,
            OwnerFilter::User(id) => session.user_id == id,
        };
        owner
            && self.source.is_none_or(|source| session.source() == source)
            && self.status.is_none_or(|status| status == IDLE)
            && cutoff.is_none_or(|min| session.updated_at.timestamp_millis() >= min)
    }

    fn sort_time(&self, session: &Session) -> i64 {
        match self.sort {
            Sort::Created => session.created_at.timestamp_millis(),
            Sort::Activity | Sort::Updated => session.updated_at.timestamp_millis(),
        }
    }

    fn group_key<'a>(&self, session: &'a Session) -> GroupKey<'a> {
        match self.group_by {
            GroupBy::None => GroupKey::Fixed("all"),
            GroupBy::Board => GroupKey::Fixed(session.source()),
            GroupBy::Status => GroupKey::Fixed("status:idle"),
            GroupBy::Owner => GroupKey::Owner(&session.user_id),
        }
    }
}

fn project_view<'a>(sessions: &'a [Session], query: &Query<'_>, now: i64) -> Snapshot<'a> {
    use std::cmp::Reverse;

    let mut any_factory = false;
    let mut owners = BTreeSet::new();
    let cutoff = query.updated_hours.map(|hours| now - hours * HOUR_MS);
    let mut matching = Vec::new();
    for session in sessions {
        any_factory |= session.source() == "board:work";
        owners.insert((session.user_id.as_str(), session.factory_owner()));
        if query.matches(session, cutoff) {
            matching.push((session, query.pinned.contains(session.session_id.as_str())));
        }
    }
    let matching_count = matching.len();
    matching.sort_unstable_by_key(|&(session, pinned)| {
        (
            Reverse(pinned),
            Reverse(query.sort_time(session)),
            Reverse(&session.session_id),
        )
    });

    // Remember the first matching row of each group, not a key sort.
    let mut by_key = HashMap::new();
    let mut groups = Vec::<Group<'a>>::new();
    for (session, pinned) in matching {
        let (index, limit) = *by_key
            .entry(query.group_key(session))
            .or_insert_with_key(|key| {
                let key = key.wire();
                let limit = query.windows.get(key.as_ref()).copied().unwrap_or(WINDOW);
                let index = groups.len();
                groups.push(Group {
                    key,
                    total: 0,
                    open_index: None,
                    rows: Vec::new(),
                });
                (index, limit)
            });
        let group = &mut groups[index];
        let open = query.open == Some(session.session_id.as_str());
        if open {
            group.open_index = Some(group.total);
        }
        if open || group.total < limit {
            group.rows.push(session.wire(pinned));
        }
        group.total += 1;
    }

    Snapshot {
        total: sessions.len(),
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
