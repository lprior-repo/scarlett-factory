use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Serialize, Serializer};
use serde_json::{Value, value::RawValue};
use sqlx::{PgConnection, PgPool, Postgres, QueryBuilder};

use super::factory_board_reads::review_board_in_use;
use super::factory_decision_query::{DecisionQuery, MILLIS_PER_DAY, date_millis, encode_cursor};
use super::factory_intake_registry::{RegistryError, ready_registry_snapshot, registry_snapshot};
use super::factory_metrics_storage::{
    MetricsStorageError, SplitWindow, require_seeded_work, require_seeded_work_among_boards,
};
use super::factory_projects::is_uuid;
use super::factory_work_item_split_migration::copy_legacy_cards_owned;

pub(super) const DECISION_COLUMNS: &str = "id::text, evaluation_id, work_item_id, decision, status, attempts, \
    COALESCE(failure_occurrence, 0) AS failure_occurrence, failure_code, last_error, created_at, updated_at, completed_at, \
    NULL::integer AS gitlab_tracking_revision";
pub(super) const DECISION_LIST_COLUMNS: &str = "d.id::text, d.evaluation_id, d.work_item_id, d.decision, \
    COALESCE(r.status,d.status) AS status, COALESCE(r.attempts,d.attempts) AS attempts, \
    COALESCE(r.failure_occurrence,d.failure_occurrence,0) AS failure_occurrence, \
    COALESCE(r.failure_code,d.failure_code) AS failure_code, COALESCE(r.last_error,d.last_error) AS last_error, \
    d.created_at, COALESCE(r.updated_at,d.updated_at) AS updated_at, COALESCE(r.completed_at,d.completed_at) AS completed_at, \
    r.tracking_revision AS gitlab_tracking_revision";
const CARDS: &str = "SELECT b.id::text, b.work_item_id, b.stage_history, w.id IS NOT NULL AS has_work, \
    COALESCE(b.board, 'work') AS board, \
    (COALESCE(b.board, 'work') IN ('work', 'review')) AS built_in_work, \
    (b.board = 'review' OR (b.board IS NULL AND source.source_type = 'pull-request')) IS TRUE AS alias_review \
    FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id = b.work_item_id::uuid \
    LEFT JOIN LATERAL (SELECT s.source_type FROM factory_work_item_sources s \
        WHERE b.board IS NULL AND s.work_item_id = b.work_item_id \
        ORDER BY (s.role IS NOT DISTINCT FROM 'attached'), s.created_at, s.id LIMIT 1) source ON true \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = ANY($3::uuid[])";
static RETRY_CARD: LazyLock<String> = LazyLock::new(|| format!("{CARDS} FOR SHARE OF b"));
const TRANSITIONS: &str = "SELECT evaluation_id, decision->>'stage' AS stage \
    FROM factory_deferred_decisions WHERE org_id = $1 AND factory_project_id = $2 \
    AND evaluation_id = ANY($3) AND decision->>'type' = 'transition' \
    AND jsonb_typeof(decision->'stage') = 'string'";
const PHASE_ROLES: &str = "SELECT phase_key, COALESCE(runner->>'context', 'work') \
    FROM factory_board_phases WHERE org_id = $1 AND factory_project_id = $2 \
    AND board_key = 'work' AND kind = 'working'";

pub(super) enum Read {
    Found(String),
    ProjectNotFound,
    InvalidCursor,
    CorruptLinkage {
        board_id: String,
        work_item_id: String,
    },
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ReadError {
    #[error("storage: {0}")]
    Storage(#[from] sqlx::Error),
    #[error("board readiness: {0}")]
    Board(MetricsStorageError),
    #[error("registry: {0}")]
    Registry(#[from] RegistryError),
    #[error("response: {0}")]
    Wire(#[from] serde_json::Error),
}

#[derive(sqlx::FromRow)]
pub(super) struct Decision {
    pub(super) id: String,
    evaluation_id: String,
    pub(super) work_item_id: Option<String>,
    decision: Value,
    status: String,
    attempts: i32,
    pub(super) failure_occurrence: i32,
    failure_code: Option<String>,
    last_error: Option<String>,
    created_at: DateTime<Utc>,
    pub(super) updated_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
    pub(super) gitlab_tracking_revision: Option<i32>,
}

#[derive(sqlx::FromRow)]
struct Card {
    id: String,
    work_item_id: String,
    stage_history: sqlx::types::Json<Vec<Value>>,
    has_work: bool,
    alias_review: bool,
    built_in_work: bool,
    board: String,
}

enum CardRows {
    Found(Vec<Card>, Vec<(String, String)>),
    MissingWork {
        board_id: String,
        work_item_id: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Page<'a> {
    decisions: Vec<Summary<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary<'a> {
    id: &'a str,
    evaluation_id: &'a str,
    work_item_id: Option<&'a str>,
    #[serde(rename = "type")]
    decision_type: WireText<'a>,
    role: Option<WireText<'a>>,
    source: Option<&'a str>,
    status: &'a str,
    attempts: i32,
    failure_occurrence: i32,
    failure_code: Option<&'a str>,
    can_retry: bool,
    last_error: Option<WireText<'a>>,
    created_at: String,
    updated_at: String,
    completed_at: Option<String>,
}

struct WireText<'a>(&'a str, usize);

impl Serialize for WireText<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error as _;
        let mut remaining = self.1;
        for (index, character) in self.0.char_indices() {
            if remaining == 0 {
                return serializer.serialize_str(&self.0[..index]);
            }
            let width = character.len_utf16();
            if width > remaining {
                let mut raw = serde_json::to_string(&self.0[..index]).map_err(S::Error::custom)?;
                raw.pop();
                let high = 0xd800 + ((u32::from(character) - 0x10000) >> 10);
                use std::fmt::Write as _;
                write!(raw, "\\u{high:04x}\"").map_err(S::Error::custom)?;
                return RawValue::from_string(raw)
                    .map_err(S::Error::custom)?
                    .serialize(serializer);
            }
            remaining -= width;
        }
        serializer.serialize_str(self.0)
    }
}

pub(super) async fn read(
    pool: &PgPool,
    window: &SplitWindow,
    org: &str,
    project: &str,
    pairs: &[(Cow<'_, str>, Cow<'_, str>)],
) -> Result<Read, ReadError> {
    if !is_uuid(project) {
        return Ok(Read::ProjectNotFound);
    }
    if !sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)",
    )
    .bind(org)
    .bind(project)
    .fetch_one(pool)
    .await?
    {
        return Ok(Read::ProjectNotFound);
    }
    let Some(query) = DecisionQuery::parse(pairs) else {
        return Ok(Read::InvalidCursor);
    };
    let registry = registry_snapshot(pool, org, project).await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;

    let mut rows = decision_rows(&mut tx, org, project, &query).await?;
    let limit = query.limit as usize;
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = rows
        .last()
        .filter(|_| more)
        .map(|last| encode_cursor(&iso(last.created_at), &last.id))
        .transpose()?;

    let roles = registry.phase_roles();
    let mut card_ids = HashSet::new();
    let mut evaluations = HashSet::new();
    for row in &rows {
        if let Some((id, _)) = row.skill_card() {
            card_ids.insert(id);
            evaluations.insert(row.evaluation_id.as_str());
        }
    }
    tx.commit().await?;
    let (cards, siblings) = if card_ids.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        let card_ids: Vec<&str> = card_ids.into_iter().collect();
        copy_legacy_cards_owned(pool, window, org, project, &card_ids).await?;
        let evaluations: Vec<&str> = evaluations.into_iter().collect();
        match card_rows(pool, org, project, &card_ids, &evaluations).await? {
            CardRows::Found(cards, siblings) => (cards, siblings),
            CardRows::MissingWork {
                board_id,
                work_item_id,
            } => {
                return Ok(Read::CorruptLinkage {
                    board_id,
                    work_item_id,
                });
            }
        }
    };
    let cards: HashMap<_, _> = cards.iter().map(|card| (card.id.as_str(), card)).collect();
    let mut transitions: HashMap<&str, HashSet<&str>> = HashMap::new();
    for (evaluation, stage) in &siblings {
        transitions.entry(evaluation).or_default().insert(stage);
    }
    let decisions = rows
        .iter()
        .map(|row| {
            let overtaken = row.skill_card().is_some_and(|(id, role)| {
                cards.get(id).is_none_or(|card| {
                    overtaken(
                        row,
                        role,
                        card,
                        roles.get(card.board.as_str()),
                        transitions.get(row.evaluation_id.as_str()),
                    )
                })
            });
            row.summary(
                row.transition_target()
                    .and_then(|(board, _)| roles.get(board)),
                overtaken,
            )
        })
        .collect();
    Ok(Read::Found(serde_json::to_string(&Page {
        decisions,
        next_cursor,
    })?))
}

async fn card_rows(
    pool: &PgPool,
    org: &str,
    project: &str,
    card_ids: &[&str],
    evaluations: &[&str],
) -> Result<CardRows, ReadError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let cards = sqlx::query_as::<_, Card>(CARDS)
        .bind(org)
        .bind(project)
        .bind(card_ids)
        .fetch_all(&mut *tx)
        .await?;
    if let Some(card) = cards.iter().find(|row| !row.has_work) {
        return Ok(CardRows::MissingWork {
            board_id: card.id.clone(),
            work_item_id: card.work_item_id.clone(),
        });
    }
    let siblings = sqlx::query_as::<_, (String, String)>(TRANSITIONS)
        .bind(org)
        .bind(project)
        .bind(evaluations)
        .fetch_all(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(CardRows::Found(cards, siblings))
}

pub(super) async fn stored_projection_ready(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, ReadError> {
    match require_seeded_work(&mut *connection, org, project).await {
        Ok(()) => Ok(!review_board_in_use(connection, org, project).await?),
        Err(MetricsStorageError::UnsupportedBoard) => Ok(false),
        Err(error) => Err(ReadError::Board(error)),
    }
}

pub(super) async fn work_board_ready(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<bool, ReadError> {
    match require_seeded_work_among_boards(&mut *connection, org, project).await {
        Ok(()) => Ok(!review_board_in_use(connection, org, project).await?),
        Err(MetricsStorageError::UnsupportedBoard) => Ok(false),
        Err(error) => Err(ReadError::Board(error)),
    }
}

pub(super) async fn work_roles(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<HashMap<String, String>, sqlx::Error> {
    Ok(sqlx::query_as::<_, (String, String)>(PHASE_ROLES)
        .bind(org)
        .bind(project)
        .fetch_all(connection)
        .await?
        .into_iter()
        .collect())
}

async fn decision_rows(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    query: &DecisionQuery<'_>,
) -> Result<Vec<Decision>, sqlx::Error> {
    let mut sql = QueryBuilder::<Postgres>::new("SELECT ");
    sql.push(DECISION_LIST_COLUMNS)
        .push(" FROM factory_deferred_decisions d LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id \
            AND r.org_id=d.org_id AND r.factory_project_id=d.factory_project_id AND r.evaluation_id=d.evaluation_id \
            AND r.work_item_id=d.work_item_id AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision WHERE d.org_id = ");
    sql.push_bind(org)
        .push(" AND d.factory_project_id = ")
        .push_bind(project);
    if !query.statuses.is_empty() {
        sql.push(" AND COALESCE(r.status,d.status) = ANY(")
            .push_bind(&query.statuses)
            .push(")");
    }
    if let Some(before) = &query.before {
        let days = before.millis.div_euclid(MILLIS_PER_DAY) as i32;
        let millis = before.millis.rem_euclid(MILLIS_PER_DAY) as i32;
        sql.push(" AND (d.created_at, d.id) < ((TIMESTAMP 'epoch' + make_interval(days => ")
            .push_bind(days)
            .push(") + ")
            .push_bind(millis)
            .push(" * INTERVAL '1 millisecond') AT TIME ZONE 'UTC', ")
            .push_bind(&before.id)
            .push("::uuid)");
    }
    sql.push(" ORDER BY d.created_at DESC, d.id DESC LIMIT ")
        .push_bind(i64::from(query.limit) + 1);
    sql.build_query_as().fetch_all(connection).await
}

impl Decision {
    fn field(&self, name: &str) -> Option<&str> {
        self.decision.get(name).and_then(Value::as_str)
    }

    fn skill_card(&self) -> Option<(&str, &str)> {
        if self.status != "failed" || self.field("type") != Some("invokeSkill") {
            return None;
        }
        Some((self.work_item_id.as_deref()?, self.field("role")?))
    }

    fn transition_to_work(&self) -> Option<&str> {
        if self.field("type") != Some("transition") || self.field("board") != Some("work") {
            return None;
        }
        self.field("stage")
    }

    fn transition_target(&self) -> Option<(&str, &str)> {
        if self.field("type") != Some("transition") {
            return None;
        }
        Some((self.field("board")?, self.field("stage")?))
    }

    pub(super) fn needs_work_role(&self) -> bool {
        self.field("role").is_none() && self.transition_to_work().is_some()
    }

    pub(super) fn audit_metadata(&self) -> impl Serialize + '_ {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Metadata<'a> {
            decision_id: &'a str,
            effect: WireText<'a>,
        }
        Metadata {
            decision_id: &self.id,
            effect: WireText(self.field("type").unwrap_or("unknown"), 64),
        }
    }

    pub(super) fn action_response(
        &self,
        roles: &HashMap<String, String>,
    ) -> Result<Vec<u8>, serde_json::Error> {
        #[derive(Serialize)]
        struct Response<'a> {
            decision: Summary<'a>,
        }
        serde_json::to_vec(&Response {
            decision: self.summary(
                self.transition_target()
                    .filter(|(board, _)| *board == "work")
                    .map(|_| roles),
                false,
            ),
        })
    }

    fn summary<'a>(
        &'a self,
        target_roles: Option<&'a HashMap<String, String>>,
        overtaken: bool,
    ) -> Summary<'a> {
        let decision_type = self.field("type").unwrap_or("unknown");
        let role = self
            .field("role")
            .map(|role| WireText(role, 32))
            .or_else(|| {
                let (_, stage) = self.transition_target()?;
                target_roles?
                    .get(stage)
                    .map(|role| WireText(role, usize::MAX))
            });
        let source = if decision_type == "upsertLinkedWorkItem" {
            self.field("source").filter(|source| {
                matches!(
                    *source,
                    "github-issue"
                        | "github-pr"
                        | "gitlab-issue"
                        | "gitlab-pr"
                        | "linear-issue"
                        | "manual"
                )
            })
        } else {
            None
        };
        let failure = failure(self.failure_code.as_deref());
        Summary {
            id: &self.id,
            evaluation_id: &self.evaluation_id,
            work_item_id: self.work_item_id.as_deref(),
            decision_type: WireText(decision_type, 64),
            role,
            source,
            status: &self.status,
            attempts: self.attempts,
            failure_occurrence: self.failure_occurrence,
            failure_code: failure.map(|(code, _)| code),
            can_retry: self.status == "failed"
                && !overtaken
                && failure.is_none_or(|(_, can_retry)| can_retry),
            last_error: self.last_error.as_deref().map(|error| WireText(error, 512)),
            created_at: iso(self.created_at),
            updated_at: iso(self.updated_at),
            completed_at: self.completed_at.map(iso),
        }
    }
    pub(super) fn retryable_failure(&self) -> bool {
        self.status == "failed"
            && failure(self.failure_code.as_deref()).is_none_or(|(_, can_retry)| can_retry)
    }
    pub(super) fn status(&self) -> &str {
        &self.status
    }
}

pub(super) async fn retry_phase_overtaken(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    row: &Decision,
) -> Result<Option<bool>, ReadError> {
    let Some((work_item_id, role)) = row.skill_card() else {
        return Ok(stored_projection_ready(connection, org, project)
            .await?
            .then_some(false));
    };
    let card = sqlx::query_as::<_, Card>(&RETRY_CARD)
        .bind(org)
        .bind(project)
        .bind(vec![work_item_id])
        .fetch_optional(&mut *connection)
        .await?;
    let Some(card) = card else {
        return Ok(Some(true));
    };
    if !card.has_work || review_board_in_use(&mut *connection, org, project).await? {
        return Ok(None);
    }
    let Some(registry) = ready_registry_snapshot(connection, org, project).await? else {
        return Ok(None);
    };
    let boards = registry.phase_roles();
    let siblings = sqlx::query_as::<_, (String, String)>(TRANSITIONS)
        .bind(org)
        .bind(project)
        .bind(vec![row.evaluation_id.clone()])
        .fetch_all(&mut *connection)
        .await?;
    let sibling_stages: HashSet<&str> = siblings.iter().map(|(_, stage)| stage.as_str()).collect();
    Ok(Some(overtaken(
        row,
        role,
        &card,
        boards.get(card.board.as_str()),
        Some(&sibling_stages),
    )))
}

fn overtaken(
    row: &Decision,
    role: &str,
    card: &Card,
    roles: Option<&HashMap<String, String>>,
    siblings: Option<&HashSet<&str>>,
) -> bool {
    let decided_at = row.created_at.timestamp_millis();
    let skill = row.field("skillName");
    let history = &card.stage_history.0;
    let carries = |stage: &str| {
        if card.built_in_work && role == "plan" {
            return stage == "planning";
        }
        let carries_role = roles
            .and_then(|roles| roles.get(stage))
            .is_some_and(|context| context == role);
        carries_role
            && (!card.built_in_work
                || role != "work"
                || (stage == "planning") == (skill == Some("factory-plan")))
    };
    let date = |value: &Value| {
        if value.is_null() {
            Some(0)
        } else {
            value.as_str().and_then(date_millis)
        }
    };
    let active_when_decided = history.iter().any(|entry| {
        entry
            .get("enteredAt")
            .and_then(date)
            .is_some_and(|entered| entered <= decided_at)
            && entry
                .get("exitedAt")
                .is_none_or(|value| date(value).is_some_and(|exited| exited > decided_at))
            && stage_of(entry, card.alias_review).is_some_and(carries)
    });
    history.iter().any(|entry| {
        entry.get("exitedAt").is_none()
            && entry
                .get("enteredAt")
                .and_then(date)
                .is_some_and(|entered| entered > decided_at)
            && stage_of(entry, card.alias_review).is_some_and(|stage| {
                (active_when_decided || !carries(stage))
                    && siblings.is_none_or(|stages| !stages.contains(stage))
            })
    })
}

fn stage_of(entry: &Value, alias_review: bool) -> Option<&str> {
    let stage = entry.get("stage")?.as_str()?;
    Some(if alias_review && stage == "review" {
        "pr-review"
    } else {
        stage
    })
}

pub(super) fn failure(code: Option<&str>) -> Option<(&str, bool)> {
    let code = code?;
    let can_retry = match code {
        "session_unavailable"
        | "source_control_missing"
        | "source_repository_missing"
        | "source_repository_ambiguous"
        | "notification_delivery_failed"
        | "run_incomplete"
        | "repository_sandbox_unresponsive"
        | "repository_clone_failed"
        | "repository_pull_failed"
        | "repository_push_failed"
        | "repository_commit_failed"
        | "repository_pr_failed"
        | "run_credentials_unavailable"
        | "factory_org_key_missing"
        | "run_failed"
        | "unknown" => true,
        "unsupported_provider_item"
        | "run_terminal_event_missing"
        | "skill_delivery_ambiguous"
        | "run_overdue"
        | "plan_approval_limit"
        | "repository_git_missing"
        | "repository_egress_blocked"
        | "repository_cli_missing"
        | "run_configuration_invalid"
        | "run_user_unauthenticated"
        | "plan_awaiting_approval"
        | "run_awaiting_input" => false,
        _ => return None,
    };
    Some((code, can_retry))
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_preserves_the_high_surrogate_when_the_limit_splits_a_scalar()
    -> Result<(), serde_json::Error> {
        assert_eq!(
            serde_json::to_string(&WireText("a\u{1f980}b", 2))?,
            r#""a\ud83e""#
        );
        assert_eq!(
            serde_json::to_string(&WireText("a\u{1f980}b", 3))?,
            "\"a\u{1f980}\""
        );
        Ok(())
    }
}
