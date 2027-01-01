use axum::Extension;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::StatusCode;
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{Value, json, value::RawValue};
use sqlx::PgPool;

use super::factory_attention_cursor::{AttentionKind, Position, iso_millis};
use super::factory_attention_page::{AttentionEntry, AttentionPage, merge_attention_pages};
use super::factory_attention_query::{AttentionQuery, View};
use super::factory_attention_receipts::{project_exists, storage_ready};
use super::factory_decision_attention as item;
use super::factory_decision_attention_sql::{self as hydration, OvertakenInput};
use super::factory_decision_query::MILLIS_PER_DAY;
use super::factory_intake_rules::project_not_found_body;
use super::factory_projects::is_uuid;
use super::{ProjectReads, native_json, native_raw_json, query_bytes};

const ORG: &str = "local";
const USER: &str = "local";
const SCAN_SIZE: usize = 50;
const SCAN_BUDGET: usize = 4;

const SUMMARY: &str = "WITH latest AS (\
    SELECT d.id::text AS id, CASE WHEN $3 = 'failed' THEN COALESCE(d.failure_occurrence, 0)::bigint ELSE 0 END AS occurrence, \
        CASE WHEN $3 = 'failed' THEN COALESCE(d.completed_at, d.updated_at) ELSE d.updated_at END AS at \
    FROM factory_deferred_decisions d WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.status = $3 \
    ORDER BY date_trunc('milliseconds', CASE WHEN $3 = 'failed' THEN COALESCE(d.completed_at, d.updated_at) \
        ELSE d.updated_at END) DESC, d.id DESC LIMIT 1\
    ), counts AS (\
    SELECT count(*) AS total FROM factory_deferred_decisions \
    WHERE org_id = $1 AND factory_project_id = $2 AND status = $3\
    ), badges AS (\
    SELECT count(*) AS seen, count(*) FILTER (WHERE state = 'archived') AS archived \
    FROM factory_attention_receipts WHERE org_id = $1 AND factory_project_id = $2 AND kind = $4 AND user_id = $5\
    ) SELECT GREATEST(0, c.total - b.archived) AS open, GREATEST(0, c.total - b.seen) AS unread, \
        l.id, l.occurrence, l.at, r.id IS NULL AS latest_unread \
    FROM counts c CROSS JOIN badges b LEFT JOIN latest l ON true \
    LEFT JOIN factory_attention_receipts r ON r.org_id = $1 AND r.factory_project_id = $2 \
        AND r.kind = $4 AND r.user_id = $5 AND r.source_id = l.id AND r.occurrence = l.occurrence";

const PAGE: &str = "SELECT d.id::text, d.evaluation_id, d.work_item_id, d.decision, \
    CASE WHEN $3 = 'failed' THEN COALESCE(d.failure_occurrence, 0)::bigint ELSE 0 END AS occurrence, \
    d.failure_code, d.last_error, d.created_at, d.updated_at, d.completed_at, r.state AS receipt_state \
    FROM factory_deferred_decisions d LEFT JOIN factory_attention_receipts r \
      ON r.org_id = d.org_id AND r.factory_project_id = d.factory_project_id AND r.user_id = $5 \
      AND r.kind = $4 AND r.source_id = d.id::text \
      AND r.occurrence = CASE WHEN $3 = 'failed' THEN COALESCE(d.failure_occurrence, 0) ELSE 0 END \
    WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.status = $3 \
      AND ($6::int IS NULL OR (date_trunc('milliseconds', CASE WHEN $3 = 'failed' \
          THEN COALESCE(d.completed_at, d.updated_at) ELSE d.updated_at END), d.id) \
          < ((TIMESTAMP 'epoch' + make_interval(days => $6) \
          + $7::int * INTERVAL '1 millisecond') AT TIME ZONE 'UTC', $8::uuid)) \
    ORDER BY date_trunc('milliseconds', CASE WHEN $3 = 'failed' THEN COALESCE(d.completed_at, d.updated_at) \
        ELSE d.updated_at END) DESC, d.id DESC LIMIT $9";

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            project_not_found_body(),
            request.headers(),
        );
    };
    let Some(query) = query_bytes(&request) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_attention_view"}),
            request.headers(),
        );
    };
    let scope = Scope {
        pool: &storage.pool,
        project: &project,
        integrations: storage.integrations,
        registry: request
            .extensions()
            .get::<std::sync::Arc<super::factory_scarlett_api_agent_controller::Registry>>()
            .map(std::sync::Arc::as_ref),
    };
    match scope.read(query).await {
        Ok(Read::Found(body)) => native_raw_json(StatusCode::OK, body, request.headers()),
        Ok(Read::NotFound) => native_json(
            StatusCode::NOT_FOUND,
            project_not_found_body(),
            request.headers(),
        ),
        Ok(Read::Invalid(error)) => native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":error}),
            request.headers(),
        ),
        Ok(Read::StorageUnavailable) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Internal Server Error"}),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native attention list error: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}

struct Scope<'a> {
    pool: &'a PgPool,
    project: &'a str,
    integrations: &'a [&'a str],
    registry: Option<&'a super::factory_scarlett_api_agent_controller::Registry>,
}

enum Read {
    Found(Vec<u8>),
    NotFound,
    Invalid(&'static str),
    StorageUnavailable,
}

#[derive(Debug, thiserror::Error)]
enum ReadError {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(transparent)]
    Applicability(#[from] hydration::OvertakenError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("invalid stored attention position")]
    Position,
    #[error("invalid stored attention item: {0:?}")]
    Item(item::Error),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WirePage<'a, T> {
    items: Vec<&'a T>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    waiting_runs: Vec<Value>,
    kinds: Kinds,
    has_more: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "kebab-case")]
struct Kinds {
    automation_failed: Summary,
    automation_proposed: Summary,
    agent_waiting: Summary,
}

#[derive(Serialize)]
struct Summary {
    open: i64,
    unread: i64,
    latest: Option<Latest>,
}

#[derive(Serialize)]
struct Latest {
    key: String,
    at: String,
    unread: bool,
}

#[derive(sqlx::FromRow)]
struct SummaryRow {
    open: i64,
    unread: i64,
    id: Option<String>,
    occurrence: Option<i64>,
    at: Option<DateTime<Utc>>,
    latest_unread: bool,
}

#[derive(sqlx::FromRow)]
struct DecisionRow {
    id: String,
    evaluation_id: String,
    work_item_id: Option<String>,
    decision: Value,
    occurrence: i64,
    failure_code: Option<String>,
    last_error: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
    receipt_state: Option<String>,
}

#[derive(Default)]
struct Page {
    entries: Vec<AttentionEntry<Box<RawValue>>>,
    has_more: bool,
    continuation: Option<Position>,
}

impl Scope<'_> {
    async fn read(&self, raw_query: &[u8]) -> Result<Read, ReadError> {
        if !is_uuid(self.project) {
            return Ok(Read::NotFound);
        }
        let mut connection = self.pool.acquire().await?;
        if !project_exists(&mut connection, ORG, self.project).await? {
            return Ok(Read::NotFound);
        }
        let query = match AttentionQuery::parse(raw_query) {
            Ok(query) => query,
            Err(error) => return Ok(Read::Invalid(error.code())),
        };
        if !storage_ready(&mut connection).await? {
            return Ok(Read::StorageUnavailable);
        }
        drop(connection);
        use item::Kind::{AutomationFailed, AutomationProposed};
        let ((failed, failed_page), (proposed, proposed_page)) = tokio::try_join!(
            self.provider(AutomationFailed, &query),
            self.provider(AutomationProposed, &query),
        )?;
        let pages = [
            (AutomationFailed, &failed_page),
            (AutomationProposed, &proposed_page),
        ]
        .map(|(kind, page)| {
            let kind = attention_kind(kind);
            AttentionPage {
                kind,
                incoming: query
                    .before
                    .as_ref()
                    .and_then(|before| before.incoming(kind)),
                entries: &page.entries,
                has_more: page.has_more,
                continuation: page.continuation.as_ref(),
            }
        });
        let result = merge_attention_pages(&pages, query.limit);
        let waiting = self.waiting_runs().await?;
        let latest = waiting.first().and_then(|row| {
            Some(Latest {
                key: row["key"].as_str()?.to_owned(),
                at: row["occurredAt"].as_str()?.to_owned(),
                unread: true,
            })
        });
        let count = waiting.len() as i64;
        let waiting_runs = if query.before.is_none()
            && query.view != View::Archived
            && query.includes(AttentionKind::AgentWaiting)
        {
            waiting
                .into_iter()
                .filter(|row| {
                    query.search.is_empty()
                        || ["title", "detail"].into_iter().any(|field| {
                            let units: Vec<_> = row[field]
                                .as_str()
                                .unwrap_or("")
                                .to_lowercase()
                                .encode_utf16()
                                .collect();
                            units
                                .windows(query.search.len())
                                .any(|window| window == query.search)
                        })
                })
                .collect()
        } else {
            Vec::new()
        };
        let kinds = Kinds {
            automation_failed: failed,
            automation_proposed: proposed,
            agent_waiting: Summary {
                open: count,
                unread: count,
                latest,
            },
        };
        Ok(Read::Found(serde_json::to_vec(&WirePage {
            items: result.items,
            waiting_runs,
            kinds,
            has_more: result.next_cursor.is_some(),
            next_cursor: result.next_cursor,
        })?))
    }

    async fn waiting_runs(&self) -> Result<Vec<Value>, sqlx::Error> {
        let Some(registry) = self.registry else {
            return Ok(Vec::new());
        };
        let runs = sqlx::query_as::<_, (String, String, String, Option<String>, i64)>(
            "SELECT kickoff_id, session_id, thread_id, work_item_name, started_at FROM factory_open_runs \
             WHERE org_id=$1 AND factory_project_id=$2 AND closed_at IS NULL AND started_at IS NOT NULL \
             ORDER BY started_at DESC, kickoff_id DESC LIMIT 200",
        ).bind(ORG).bind(self.project).fetch_all(self.pool).await?;
        let saved = sqlx::query_as::<_, (String, String, String, Option<String>, i64, String)>(
            "SELECT w.run_id, w.session_id, w.thread_id, s.title, (extract(epoch FROM w.updated_at)*1000)::bigint, w.tool_name
             FROM public.controller_pending_invocations w JOIN source_control_sessions s ON s.session_id=w.session_id
             JOIN factory_project_repositories pr ON pr.id::text=s.project_repository_id
             JOIN factory_project_source_control_connections c ON c.id::text=pr.connection_id
             WHERE (w.phase='waiting' OR (w.phase='answered' AND w.owner_id<>$4)) AND NOT w.dispatched AND s.org_id=$1 AND s.factory_project_id=$2
             AND c.factory_project_id=$2 AND c.integration_id=ANY($3)
             AND (s.visibility IS DISTINCT FROM 'private' OR s.user_id=$1)
             ORDER BY w.updated_at DESC, w.run_id DESC LIMIT 200",
        ).bind(ORG).bind(self.project).bind(self.integrations).bind(&registry.wait_owner).fetch_all(self.pool).await?;
        let mut pending = saved;
        for (run, session, thread, title, started) in runs {
            if let Some(tool) = registry.pending_run_tool(&session, &thread, &run).await {
                pending.push((run, session, thread, title, started, tool));
            }
        }
        pending.sort_unstable_by(|a, b| (b.4, &b.0).cmp(&(a.4, &a.0)));
        let mut waiting = Vec::new();
        for (run, session, thread, title, started, tool) in pending.into_iter().take(200) {
            let detail = match tool.as_str() {
                "ask_user" => "Agent is waiting for an answer",
                "submit_plan" => "Plan waiting for review",
                _ => "Agent is waiting for tool approval",
            };
            let at = item::iso_from_millis(started).map_err(|error| {
                sqlx::Error::Protocol(format!("Invalid open run timestamp: {error:?}"))
            })?;
            waiting.push(json!({
                    "key":format!("agent-waiting:{run}"),"kind":"agent-waiting",
                    "title":title.unwrap_or_else(|| detail.to_owned()),"detail":detail,
                    "occurredAt":at,
                    "read":false,"archived":false,"occurrence":0,
                    "target":{"kind":"thread","sessionId":session,"threadId":thread},"sessionId":session,
                }));
        }
        Ok(waiting)
    }

    async fn provider(
        &self,
        kind: item::Kind,
        query: &AttentionQuery,
    ) -> Result<(Summary, Page), ReadError> {
        tokio::try_join!(self.summary(kind), self.page(kind, query))
    }

    async fn summary(&self, kind: item::Kind) -> Result<Summary, ReadError> {
        let wire = attention_kind(kind).wire();
        let row: SummaryRow = sqlx::query_as(SUMMARY)
            .bind(ORG)
            .bind(self.project)
            .bind(kind.status())
            .bind(wire)
            .bind(USER)
            .fetch_one(self.pool)
            .await?;
        let latest = row
            .id
            .zip(row.occurrence)
            .zip(row.at)
            .map(|((id, occurrence), at)| Latest {
                key: format!(
                    "factory:{}:attention:{wire}:{id}:{occurrence}",
                    self.project
                ),
                at: iso_millis(at.timestamp_millis()),
                unread: row.latest_unread,
            });
        Ok(Summary {
            open: row.open,
            unread: row.unread,
            latest,
        })
    }

    async fn page(&self, kind: item::Kind, query: &AttentionQuery) -> Result<Page, ReadError> {
        let attention_kind = attention_kind(kind);
        if !query.includes(attention_kind) {
            return Ok(Page::default());
        }
        let incoming = query
            .before
            .as_ref()
            .and_then(|before| before.incoming(attention_kind));
        let mut position = None;
        let mut page = Page {
            entries: Vec::with_capacity(query.limit),
            ..Page::default()
        };
        let filter = item::Query {
            view: match query.view {
                View::Open => item::View::Open,
                View::Unread => item::View::Unread,
                View::Archived => item::View::Archived,
            },
            search: (!query.search.is_empty()).then_some(query.search.as_slice()),
        };
        for _ in 0..SCAN_BUDGET {
            let (rows, has_more) = self
                .decision_page(kind, position.as_ref().or(incoming))
                .await?;
            let Some(last) = rows.last() else {
                return Ok(page);
            };
            let limit_hit = self
                .append(kind, &filter, &rows, &mut page.entries, query.limit)
                .await?;
            if limit_hit || !has_more {
                page.has_more = limit_hit;
                return Ok(page);
            }
            position = Some(
                Position::new(last.occurred_at(kind), last.id.clone())
                    .ok_or(ReadError::Position)?,
            );
        }
        page.has_more = true;
        page.continuation = position;
        Ok(page)
    }

    async fn decision_page(
        &self,
        kind: item::Kind,
        before: Option<&Position>,
    ) -> Result<(Vec<DecisionRow>, bool), sqlx::Error> {
        let mut rows = sqlx::query_as(PAGE)
            .bind(ORG)
            .bind(self.project)
            .bind(kind.status())
            .bind(attention_kind(kind).wire())
            .bind(USER)
            .bind(before.map(|p| p.millis().div_euclid(MILLIS_PER_DAY) as i32))
            .bind(before.map(|p| p.millis().rem_euclid(MILLIS_PER_DAY) as i32))
            .bind(before.map(Position::id))
            .bind((SCAN_SIZE + 1) as i64)
            .fetch_all(self.pool)
            .await?;
        let more = rows.len() > SCAN_SIZE;
        rows.truncate(SCAN_SIZE);
        Ok((rows, more))
    }

    async fn append(
        &self,
        kind: item::Kind,
        filter: &item::Query<'_>,
        rows: &[DecisionRow],
        entries: &mut Vec<AttentionEntry<Box<RawValue>>>,
        limit: usize,
    ) -> Result<bool, ReadError> {
        let inputs: Vec<_> = rows.iter().map(DecisionRow::applicability).collect();
        let work_item_ids: Vec<_> = rows
            .iter()
            .filter_map(|row| row.work_item_id.as_deref())
            .collect();
        let (linked, overtaken) = tokio::join!(
            hydration::linked_items(self.pool, ORG, self.project, &work_item_ids),
            hydration::overtaken_decision_ids(self.pool, ORG, self.project, &inputs),
        );
        let linked = linked?;
        let overtaken = overtaken?;
        rows.iter().try_fold(false, |limit_hit, row| {
            let linked = row.work_item_id.as_ref().and_then(|id| linked.get(id));
            let projection = item::project(
                &item::Input {
                    kind,
                    factory_project_id: self.project,
                    decision: row.projection(kind),
                    linked: linked.map(hydration::StoredLinkedItem::as_projection_item),
                    receipt: row.receipt_state.as_deref().map(|state| item::Receipt {
                        archived: state == "archived",
                    }),
                    overtaken: overtaken.contains(&row.id),
                },
                filter,
            )
            .map_err(ReadError::Item)?;
            let Some(projected) = projection else {
                return Ok(limit_hit);
            };
            if entries.len() == limit {
                return Ok(true);
            }
            let millis = projected.resume.occurred_at_ms;
            let position = Position::new(millis, projected.resume.id).ok_or(ReadError::Position)?;
            entries.push(AttentionEntry {
                occurred_ms: millis,
                resume: Some(position),
                item: RawValue::from_string(projected.item.to_json())?,
            });
            Ok(limit_hit)
        })
    }
}

fn attention_kind(kind: item::Kind) -> AttentionKind {
    match kind {
        item::Kind::AutomationFailed => AttentionKind::AutomationFailed,
        item::Kind::AutomationProposed => AttentionKind::AutomationProposed,
    }
}

impl DecisionRow {
    fn occurred_at(&self, kind: item::Kind) -> i64 {
        match kind {
            item::Kind::AutomationFailed => self.completed_at.unwrap_or(self.updated_at),
            item::Kind::AutomationProposed => self.updated_at,
        }
        .timestamp_millis()
    }

    fn field(&self, name: &str) -> Option<&str> {
        self.decision.get(name).and_then(Value::as_str)
    }

    fn projection(&self, kind: item::Kind) -> item::Decision<'_> {
        item::Decision {
            id: &self.id,
            status: kind.status(),
            work_item_id: self.work_item_id.as_deref(),
            payload_type: self.field("type"),
            payload_stage: self.field("stage"),
            payload_role: self.field("role"),
            failure_code: item::FailureCodeField::from_stored(self.failure_code.as_deref()),
            failure_occurrence: self.occurrence,
            last_error: self.last_error.as_deref(),
            completed_at_ms: self.completed_at.map(|at| at.timestamp_millis()),
            updated_at_ms: self.updated_at.timestamp_millis(),
        }
    }

    fn applicability(&self) -> OvertakenInput<'_> {
        OvertakenInput {
            id: &self.id,
            evaluation_id: &self.evaluation_id,
            work_item_id: self.work_item_id.as_deref(),
            created_at: self.created_at,
            role: self.field("role"),
            decision_type: self.field("type"),
            skill_name: self.field("skillName"),
        }
    }
}
