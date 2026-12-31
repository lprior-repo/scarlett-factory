use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

const WAITING_LIMIT: usize = 50;
const PROJECT_READ_CLOCK: &str =
    "SELECT transaction_timestamp() FROM factory_projects WHERE org_id = $1 AND id = $2::uuid";
const DECISIONS: &str = "SELECT id::text, work_item_id, actor, causal_chain, decision, status, \
    available_at, lease_expires_at, created_at, updated_at \
    FROM factory_deferred_decisions WHERE org_id = $1 AND factory_project_id = $2 \
    AND status IN ('pending', 'retry', 'leased') ORDER BY created_at ASC";
const CARDS: &str = "SELECT b.id::text, b.work_item_id, b.board, b.stages, w.id IS NOT NULL AS work_item_exists, \
    w.title, source.key, source.source_type, \
    CASE WHEN b.board = 'review' THEN EXISTS ( \
        SELECT 1 FROM factory_board_items r WHERE r.org_id = $1 AND r.factory_project_id = $2 \
        AND r.board = 'review' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(r.stages::jsonb) s(stage) \
            WHERE stage NOT IN ('done', 'canceled'))) ELSE false END AS review_kept \
    FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    LEFT JOIN LATERAL (SELECT s.key, s.source_type FROM factory_work_item_sources s \
        WHERE s.work_item_id = b.work_item_id ORDER BY (s.role IS NOT DISTINCT FROM 'attached'), \
        s.created_at, s.id LIMIT 1) source ON true \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id::text = ANY($3) \
    ORDER BY b.created_at ASC, b.id ASC";
const OLDER_CARDS_POSSIBLE: &str = "SELECT to_regclass('work_items') IS NOT NULL AND EXISTS ( \
    SELECT 1 FROM unnest($1::text[]) missing(id) \
    WHERE NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.id::text = missing.id) \
    AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id::text = missing.id))";
const OLDER_CARDS: &str = "SELECT l.id::text, l.board, l.stages, l.title, \
    coalesce(l.external_source, 'null'::jsonb) AS external_source, coalesce(l.metadata, 'null'::jsonb) AS metadata \
    FROM work_items l \
    WHERE l.org_id = $1 AND l.factory_project_id = $2 AND l.id::text = ANY($3) \
    AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.id = l.id) \
    AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id = l.id) \
    ORDER BY l.created_at ASC, l.id ASC";
const OLDER_REVIEW_OPEN: &str = "SELECT EXISTS (SELECT 1 FROM factory_board_items r \
    WHERE r.org_id = $1 AND r.factory_project_id = $2 \
    AND r.board = 'review' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(r.stages::jsonb) s(stage) \
        WHERE stage NOT IN ('done', 'canceled')))";

#[derive(Clone, Copy, Serialize)]
pub(super) struct SlotUsage {
    #[serde(rename = "inUse")]
    pub(super) in_use: usize,
    pub(super) cap: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Slots {
    pub(super) automated: SlotUsage,
    pub(super) interactive: SlotUsage,
}

#[derive(sqlx::FromRow)]
struct Decision {
    id: String,
    work_item_id: Option<String>,
    actor: Option<Value>,
    causal_chain: Option<Value>,
    decision: Value,
    status: String,
    available_at: DateTime<Utc>,
    lease_expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct Card {
    id: String,
    work_item_id: String,
    board: Option<String>,
    stages: Value,
    work_item_exists: bool,
    title: Option<String>,
    key: Option<String>,
    source_type: Option<String>,
    review_kept: bool,
}

#[derive(Clone, Copy)]
enum Lane {
    Automated,
    Interactive,
}

impl Lane {
    fn name(self) -> &'static str {
        match self {
            Self::Automated => "automated",
            Self::Interactive => "interactive",
        }
    }
}

impl Decision {
    fn lane(&self) -> Option<Lane> {
        let actor = self.actor.as_ref();
        let root_event =
            matches!(self.causal_chain.as_ref(), Some(Value::Array(chain)) if chain.is_empty());
        match self.decision["type"].as_str()? {
            "sendMessage" | "signalActivity"
                if self.decision["idleBehavior"] != "persist"
                    && root_event
                    && actor.is_some_and(|actor| {
                        actor["type"] == "github"
                            && actor["human"].as_bool() == Some(true)
                            && actor["trusted"].as_bool() == Some(true)
                            && actor["factoryAuthored"].as_bool() == Some(false)
                    }) =>
            {
                Some(Lane::Interactive)
            }
            "invokeSkill" | "sendMessage" | "signalActivity" => Some(Lane::Automated),
            _ => None,
        }
    }

    fn card_id(&self) -> Option<&str> {
        self.work_item_id.as_deref().filter(|id| !id.is_empty())
    }

    fn entry(
        &self,
        lane: Lane,
        state: &'static str,
        since: DateTime<Utc>,
        cards: &HashMap<String, Value>,
    ) -> Value {
        json!({
            "decisionId": self.id,
            "state": state,
            "type": self.decision["type"],
            "lane": lane.name(),
            "role": self.decision["role"].as_str(),
            "skillName": if self.decision["type"] == "invokeSkill" { self.decision["skillName"].as_str() } else { None },
            "queuedSince": since.to_rfc3339_opts(SecondsFormat::Millis, true),
            "workItem": self.card_id().and_then(|id| cards.get(id)),
        })
    }
}

impl Card {
    fn projection(self) -> Option<(String, Value)> {
        let title = self.title?;
        let review_alias = self.board.as_deref() == Some("review") && !self.review_kept
            || self.board.is_none() && self.source_type.as_deref() == Some("pull-request");
        let phase = match self.stages.as_array()?.as_slice() {
            [phase] if review_alias && phase == "review" => Value::String("pr-review".into()),
            [phase] => phase.clone(),
            _ => Value::Null,
        };
        let board = if review_alias {
            Some("work".into())
        } else {
            self.board
        };
        let body = json!({ "id": self.id, "key": self.key, "title": title, "board": board, "phase": phase });
        Some((self.id, body))
    }
}

#[derive(sqlx::FromRow)]
struct OlderCard {
    id: String,
    board: Option<String>,
    stages: Value,
    title: String,
    external_source: Value,
    metadata: Value,
}

impl OlderCard {
    /// Projects an older-only card with the same wire shape as `Card::projection`: the split
    /// migration never copied it (source conflict) or the backfill has not reached it, so the
    /// older row is the only authority. Source key derivation matches the split migration's
    /// `source_row`, so the value matches what a successful copy would have stored.
    fn projection(self, review_open: bool) -> Value {
        let source = super::factory_work_item_split_migration::source_row(
            Some(&self.external_source),
            &self.metadata,
        )
        .flatten();
        let review_alias = self.board.as_deref() == Some("review") && !review_open
            || self.board.is_none()
                && source
                    .as_ref()
                    .is_some_and(|source| source.source_type == "pull-request");
        let phase = match self.stages.as_array().map(|stages| stages.as_slice()) {
            Some([phase]) if review_alias && *phase == "review" => json!("pr-review"),
            Some([phase]) => phase.clone(),
            _ => Value::Null,
        };
        let board = if review_alias {
            json!("work")
        } else {
            self.board.map_or(Value::Null, Value::String)
        };
        json!({
            "id": self.id,
            "key": source.as_ref().and_then(|source| source.key.as_deref()),
            "title": self.title,
            "board": board,
            "phase": phase,
        })
    }
}

#[derive(Default)]
struct Waiting<'a> {
    count: usize,
    listed: Vec<&'a Decision>,
}

impl<'a> Waiting<'a> {
    fn push(&mut self, row: &'a Decision) {
        self.count += 1;
        if self.listed.len() < WAITING_LIMIT {
            self.listed.push(row);
        }
    }

    fn entries(&self, lane: Lane) -> impl Iterator<Item = (Lane, usize, &'a Decision)> + '_ {
        self.listed
            .iter()
            .enumerate()
            .map(move |(index, row)| (lane, index + 1, *row))
    }
}

#[derive(Default)]
struct Queue<'a> {
    claimed: Vec<(Lane, &'a Decision)>,
    interactive: Waiting<'a>,
    automated: Waiting<'a>,
}

impl<'a> Queue<'a> {
    fn collect(rows: &'a [Decision], now: DateTime<Utc>) -> Self {
        let mut queue = Self::default();
        let now = now.timestamp_millis();
        for row in rows {
            let Some(lane) = row.lane() else { continue };
            if row.status == "leased" {
                if row
                    .lease_expires_at
                    .is_some_and(|expires_at| expires_at.timestamp_millis() > now)
                {
                    queue.claimed.push((lane, row));
                    continue;
                }
            } else if row.available_at.timestamp_millis() > now {
                continue;
            }
            match lane {
                Lane::Interactive => queue.interactive.push(row),
                Lane::Automated => queue.automated.push(row),
            }
        }
        queue
    }

    fn listed(&self) -> impl Iterator<Item = (Lane, usize, &'a Decision)> + '_ {
        self.interactive
            .entries(Lane::Interactive)
            .chain(self.automated.entries(Lane::Automated))
            .take(WAITING_LIMIT)
    }

    fn card_ids(&self) -> Vec<&'a str> {
        let mut ids = self
            .claimed
            .iter()
            .map(|(_, row)| *row)
            .chain(self.listed().map(|(_, _, row)| row))
            .filter_map(Decision::card_id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn body(self, slots: Option<Slots>, cards: &HashMap<String, Value>) -> Value {
        let claimed = self
            .claimed
            .iter()
            .map(|(lane, row)| row.entry(*lane, "claimed", row.updated_at, cards))
            .collect::<Vec<_>>();
        let queued = self
            .listed()
            .map(|(lane, position, row)| {
                let mut entry =
                    row.entry(lane, "waiting", row.created_at.max(row.available_at), cards);
                entry["position"] = json!(position);
                entry
            })
            .collect::<Vec<_>>();
        json!({
            "slots": slots.map(|slots| json!({"scope": "server", "inUse": slots.automated.in_use,
                "cap": slots.automated.cap, "interactive": slots.interactive})),
            "running": claimed.len(),
            "claimed": claimed,
            "queuedCount": self.automated.count + self.interactive.count,
            "queuedByLane": {"automated": self.automated.count, "interactive": self.interactive.count},
            "queued": queued,
        })
    }
}

pub(super) enum Read {
    Found(Value),
    ProjectNotFound,
    CorruptLinkage {
        board_id: String,
        work_item_id: String,
    },
    NeedsMigration,
}

pub(super) async fn read(
    pool: &PgPool,
    org: &str,
    project: &str,
    slots: Option<Slots>,
) -> Result<Read, sqlx::Error> {
    if !is_uuid(project) {
        return Ok(Read::ProjectNotFound);
    }
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let Some(now) = sqlx::query_scalar::<_, DateTime<Utc>>(PROJECT_READ_CLOCK)
        .bind(org)
        .bind(project)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(Read::ProjectNotFound);
    };
    let rows = sqlx::query_as::<_, Decision>(DECISIONS)
        .bind(org)
        .bind(project)
        .fetch_all(&mut *tx)
        .await?;
    let queue = Queue::collect(&rows, now);
    let ids = queue.card_ids();
    let mut cards = HashMap::new();
    if !ids.is_empty() {
        let rows = sqlx::query_as::<_, Card>(CARDS)
            .bind(org)
            .bind(project)
            .bind(&ids)
            .fetch_all(&mut *tx)
            .await?;
        let missing = rows.len() < ids.len();
        for row in rows {
            if !row.work_item_exists {
                return Ok(Read::CorruptLinkage {
                    board_id: row.id,
                    work_item_id: row.work_item_id,
                });
            }
            let Some((id, card)) = row.projection() else {
                return Ok(Read::NeedsMigration);
            };
            cards.insert(id, card);
        }
        if missing
            && sqlx::query_scalar::<_, bool>(OLDER_CARDS_POSSIBLE)
                .bind(&ids)
                .fetch_one(&mut *tx)
                .await?
        {
            let older_rows = sqlx::query_as::<_, OlderCard>(OLDER_CARDS)
                .bind(org)
                .bind(project)
                .bind(&ids)
                .fetch_all(&mut *tx)
                .await?;
            if !older_rows.is_empty() {
                let review_open = sqlx::query_scalar::<_, bool>(OLDER_REVIEW_OPEN)
                    .bind(org)
                    .bind(project)
                    .fetch_one(&mut *tx)
                    .await?;
                for row in older_rows {
                    let id = row.id.clone();
                    cards.insert(id, row.projection(review_open));
                }
            }
        }
    }
    let body = queue.body(slots, &cards);
    tx.commit().await?;
    Ok(Read::Found(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use replay_db_rs::{ReplayDb, ToolPaths};
    use std::sync::Arc;
    use tokio::sync::{Notify, watch};
    use tower::ServiceExt;

    #[tokio::test]
    async fn mounted_queue_projects_older_only_cards_beside_normalized_and_tombstoned()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::units::{self, factory_scarlett_api_agent_controller::test_support::storage_at};
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        db.apply(r#"
            CREATE TABLE work_items (
                id uuid NOT NULL PRIMARY KEY,
                org_id text NOT NULL,
                factory_project_id text NOT NULL,
                board text,
                external_source jsonb,
                source_key text,
                claim_key text,
                parent_work_item_id text,
                title text NOT NULL,
                description text,
                stages jsonb NOT NULL,
                stage_history jsonb NOT NULL,
                sessions jsonb NOT NULL,
                metadata jsonb,
                triage_type text,
                autonomy_armed_at timestamp with time zone,
                plans_preapproved_at timestamp with time zone,
                accepted_at timestamp with time zone,
                comment_count integer DEFAULT 0 NOT NULL,
                feed_activity_at timestamp with time zone,
                revision integer DEFAULT 1 NOT NULL,
                created_by text NOT NULL,
                created_at timestamp with time zone NOT NULL,
                updated_at timestamp with time zone NOT NULL
            );
            INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
                ('c0ffee00-0000-4000-8000-000000000001', 'local', 'owner', 'Legacy queue', now(), now()),
                ('c0ffee00-0000-4000-8000-000000000002', 'other', 'owner', 'Foreign', now(), now());
            INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES
                ('71000000-0000-4000-8000-0000000000a1', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', 'Normalized planning card', now(), now());
            INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board,
                stages, stage_history, sessions, created_by, created_at, updated_at) VALUES
                ('72000000-0000-4000-8000-0000000000a1', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', '71000000-0000-4000-8000-0000000000a1',
                 'work', '["planning"]', '[]', '{}', 'legacy-queue', now(), now());
            INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id,
                provider, integration_id, source_type, external_id, key, labels, created_at, updated_at)
            VALUES (gen_random_uuid(), 'local', 'c0ffee00-0000-4000-8000-000000000001',
                '71000000-0000-4000-8000-0000000000a1', 'github', 'github', 'issue', 'issue:42',
                '#42', '[]', now(), now());
            INSERT INTO work_items (id, org_id, factory_project_id, board, external_source, title,
                stages, stage_history, sessions, metadata, created_by, created_at, updated_at) VALUES
                ('73000000-0000-4000-8000-0000000000b1', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', 'review',
                 '{"type":"issue","integrationId":"github","externalId":"42"}',
                 'Legacy review conflict card', '["review"]', '[]', '{}',
                 '{"githubIssueNumber":42}', 'legacy-queue', now(), now()),
                ('73000000-0000-4000-8000-0000000000c1', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', 'work', NULL,
                 'Tombstoned legacy card', '["building"]', '[]', '{}', NULL,
                 'legacy-queue', now(), now());
            INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at) VALUES
                ('73000000-0000-4000-8000-0000000000c1', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', now());
            INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                available_at, created_at, updated_at) VALUES
                ('c0ffee01-0000-4000-8000-0000000000d1', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', 'eval-legacy-queue',
                 '72000000-0000-4000-8000-0000000000a1', 'job-legacy-normalized', '[]',
                 '{"type":"invokeSkill","skillName":"qa-normalized"}', 'pending', 0,
                 '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z', '2026-02-01T00:00:00Z'),
                ('c0ffee01-0000-4000-8000-0000000000d2', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', 'eval-legacy-queue',
                 '73000000-0000-4000-8000-0000000000b1', 'job-legacy-only', '[]',
                 '{"type":"invokeSkill","skillName":"qa-legacy"}', 'pending', 0,
                 '2026-02-01T00:00:01Z', '2026-02-01T00:00:01Z', '2026-02-01T00:00:01Z'),
                ('c0ffee01-0000-4000-8000-0000000000d3', 'local',
                 'c0ffee00-0000-4000-8000-000000000001', 'eval-legacy-queue',
                 '73000000-0000-4000-8000-0000000000c1', 'job-legacy-tombstoned', '[]',
                 '{"type":"invokeSkill","skillName":"qa-tombstoned"}', 'pending', 0,
                 '2026-02-01T00:00:02Z', '2026-02-01T00:00:02Z', '2026-02-01T00:00:02Z');
        "#).await?;
        let (_stop, shutdown) = watch::channel(false);
        let local = "c0ffee00-0000-4000-8000-000000000001";
        let router = || {
            let storage = units::ProjectReads {
                dispatch_enabled: true,
                ..storage.clone()
            };
            let runtime = units::DispatchRuntime::new(storage.pool.clone(), shutdown.clone());
            units::router(
                storage,
                Arc::default(),
                Arc::new(Notify::new()),
                units::Original::Disabled,
                runtime,
            )
        };
        let (status, body) = queue_response(router(), local).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["slots"],
            json!({"scope":"server","inUse":0,"cap":8,
            "interactive":{"inUse":0,"cap":2}})
        );
        assert_eq!(body["running"], 0);
        assert_eq!(body["claimed"], json!([]));
        assert_eq!(body["queuedCount"], 3);
        assert_eq!(body["queuedByLane"], json!({"automated":3,"interactive":0}));
        let queued = body["queued"].as_array().ok_or("queued missing")?;
        assert_eq!(queued.len(), 3);
        assert_eq!(
            queued[0]["decisionId"],
            "c0ffee01-0000-4000-8000-0000000000d1"
        );
        assert_eq!(
            queued[0]["workItem"],
            json!({"id":"72000000-0000-4000-8000-0000000000a1","key":"#42",
            "title":"Normalized planning card","board":"work","phase":"planning"})
        );
        assert_eq!(
            queued[1]["decisionId"],
            "c0ffee01-0000-4000-8000-0000000000d2"
        );
        assert_eq!(
            queued[1]["workItem"],
            json!({"id":"73000000-0000-4000-8000-0000000000b1","key":"#42",
            "title":"Legacy review conflict card","board":"work","phase":"pr-review"})
        );
        assert_eq!(
            queued[2]["decisionId"],
            "c0ffee01-0000-4000-8000-0000000000d3"
        );
        assert_eq!(queued[2]["workItem"], Value::Null);
        let (status, _) = queue_response(router(), "c0ffee00-0000-4000-8000-000000000002").await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        drop(storage);
        db.stop().await?;
        Ok(())
    }

    #[tokio::test]
    async fn mounted_queue_distinguishes_missing_card_from_broken_native_linkage()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::units::{self, factory_scarlett_api_agent_controller::test_support::storage_at};
        use std::time::Duration;

        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let project = "bb193bc0-e112-4f28-88a0-bd904be90aa8";
        db.apply(r#"
            INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
            VALUES ('bb193bc0-e112-4f28-88a0-bd904be90aa8', 'local', 'owner', 'Local', now(), now());
            CREATE TABLE IF NOT EXISTS work_items (
                id uuid PRIMARY KEY,
                org_id text NOT NULL,
                factory_project_id text NOT NULL
            );
            INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id, deleted_at)
            VALUES ('72000000-0000-4000-8000-000000000001', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8', now());
            INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                available_at, created_at, updated_at)
            VALUES ('bbc2ac60-42c6-4caf-818a-a07b4c85b701', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'eval-missing',
                '72000000-0000-4000-8000-000000000001', 'job-missing-card', '[]',
                '{"type":"invokeSkill","skillName":"missing-card"}', 'pending', 0,
                now(), now(), now());
        "#).await?;

        let (_stop, shutdown) = watch::channel(false);
        let mut mounted = storage.clone();
        mounted.dispatch_enabled = false;
        let runtime = units::DispatchRuntime::new(mounted.pool.clone(), shutdown);
        let router = units::router(
            mounted,
            Arc::default(),
            Arc::new(Notify::new()),
            units::Original::Disabled,
            runtime,
        );
        let mut guard = storage.pool.begin().await?;
        sqlx::query("LOCK TABLE work_items IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *guard)
            .await?;
        let older_lock_held: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE pid = pg_backend_pid() \
             AND relation = 'work_items'::regclass AND mode = 'AccessExclusiveLock' AND granted)",
        )
        .fetch_one(&mut *guard)
        .await?;
        assert!(older_lock_held);

        let (status, missing) = tokio::time::timeout(
            Duration::from_secs(5),
            queue_response(router.clone(), project),
        )
        .await??;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(missing["queuedCount"], 1);
        assert_eq!(
            missing["queued"][0]["decisionId"],
            "bbc2ac60-42c6-4caf-818a-a07b4c85b701"
        );
        assert_eq!(missing["queued"][0]["workItem"], Value::Null);

        db.apply(
            r#"
            INSERT INTO factory_board_items (
                id, org_id, factory_project_id, work_item_id, board, stages,
                stage_history, sessions, created_by, created_at, updated_at
            ) VALUES (
                '72000000-0000-4000-8000-000000000002', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8',
                '71000000-0000-4000-8000-000000000002', 'work', '["planning"]',
                '[]', '{}', 'queue-linkage-test', now(), now()
            );
            INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                available_at, created_at, updated_at)
            VALUES ('bbc2ac60-42c6-4caf-818a-a07b4c85b702', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'eval-broken',
                '72000000-0000-4000-8000-000000000002', 'job-broken-card-link', '[]',
                '{"type":"invokeSkill","skillName":"broken-card-link"}', 'pending', 0,
                now(), now(), now());
        "#,
        )
        .await?;
        let (status, broken) =
            tokio::time::timeout(Duration::from_secs(5), queue_response(router, project)).await??;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(broken["error"], "internal_error");
        assert_eq!(
            broken["message"],
            "Board item 72000000-0000-4000-8000-000000000002 has no work item 71000000-0000-4000-8000-000000000002."
        );

        guard.rollback().await?;
        drop(storage);
        db.stop().await?;
        Ok(())
    }

    #[tokio::test]
    async fn mounted_queue_preserves_scoped_work_when_dispatcher_is_disabled()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::units::{self, factory_scarlett_api_agent_controller::test_support::storage_at};
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        db.apply("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) VALUES
            ('bb193bc0-e112-4f28-88a0-bd904be90aa8', 'local', 'owner', 'Local', now(), now()),
            ('bb193bc0-e112-4f28-88a0-bd904be90aa9', 'other', 'owner', 'Foreign', now(), now())").await?;
        db.apply(r#"
            INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                idempotency_key, causal_chain, decision, status, attempts, available_at, created_at, updated_at)
            VALUES ('bbc2ac60-42c6-4caf-818a-a07b4c85b7ff', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'eval-local', 'job-local', '[]',
                '{"type":"invokeSkill","skillName":"qa-local"}', 'pending', 0,
                '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');
        "#).await?;
        let (_stop, shutdown) = watch::channel(false);
        let router = |dispatch_enabled| {
            let storage = units::ProjectReads {
                dispatch_enabled,
                ..storage.clone()
            };
            let runtime = units::DispatchRuntime::new(storage.pool.clone(), shutdown.clone());
            units::router(
                storage,
                Arc::default(),
                Arc::new(Notify::new()),
                units::Original::Disabled,
                runtime,
            )
        };
        let local = "bb193bc0-e112-4f28-88a0-bd904be90aa8";
        let (status, disabled) = queue_response(router(false), local).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(disabled.get("slots"), Some(&Value::Null));
        assert_eq!(disabled["queuedCount"], 1);
        assert_eq!(
            disabled["queued"][0]["decisionId"],
            "bbc2ac60-42c6-4caf-818a-a07b4c85b7ff"
        );
        assert_eq!(disabled["queued"][0]["skillName"], "qa-local");
        let (status, enabled) = queue_response(router(true), local).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            enabled["slots"],
            json!({"scope":"server","inUse":0,"cap":8,
            "interactive":{"inUse":0,"cap":2}})
        );
        assert_eq!(enabled["queued"], disabled["queued"]);
        let (status, _) =
            queue_response(router(false), "bb193bc0-e112-4f28-88a0-bd904be90aa9").await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        drop(storage);
        db.stop().await?;
        Ok(())
    }

    #[tokio::test]
    async fn mounted_queue_keeps_counts_and_card_projection_on_one_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::units::{self, factory_scarlett_api_agent_controller::test_support::storage_at};
        use std::time::Duration;

        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage = storage_at(&db.url());
        crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
        let project = "bb193bc0-e112-4f28-88a0-bd904be90aa8";
        db.apply(r#"
            INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
            VALUES ('bb193bc0-e112-4f28-88a0-bd904be90aa8', 'local', 'owner', 'Local', now(), now());
            INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
            VALUES ('71000000-0000-4000-8000-000000000101', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'Snapshot card', now(), now());
            INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                stage_history, sessions, created_by, created_at, updated_at)
            VALUES ('72000000-0000-4000-8000-000000000101', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8',
                '71000000-0000-4000-8000-000000000101', 'work', '["planning"]',
                '[]', '{}', 'queue-snapshot-test', now(), now());
            INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                work_item_id, idempotency_key, causal_chain, decision, status, attempts,
                available_at, created_at, updated_at)
            VALUES ('bbc2ac60-42c6-4caf-818a-a07b4c85b701', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'queue-snapshot',
                '72000000-0000-4000-8000-000000000101', 'queue-snapshot-target', '[]',
                '{"type":"invokeSkill","skillName":"snapshot-target"}', 'pending', 0,
                now() - interval '1 hour', now(), now());
            INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                idempotency_key, causal_chain, decision, status, attempts, available_at,
                lease_expires_at, created_at, updated_at)
            VALUES ('bbc2ac60-42c6-4caf-818a-a07b4c85b702', 'local',
                'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'queue-snapshot',
                'queue-snapshot-claimed', '[]', '{"type":"invokeSkill"}', 'leased', 1,
                now() - interval '1 hour', now() + interval '1 hour', now(), now());
            INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id,
                idempotency_key, causal_chain, decision, status, attempts, available_at, created_at, updated_at)
            SELECT ('bbc2ac60-42c6-4caf-818a-' || lpad(n::text, 12, '0'))::uuid,
                'local', 'bb193bc0-e112-4f28-88a0-bd904be90aa8', 'queue-snapshot',
                'queue-snapshot-waiting-' || n, '[]', '{"type":"invokeSkill"}', 'pending', 0,
                now() - interval '1 hour', now() + n * interval '1 second', now()
            FROM generate_series(1, 51) AS n;
        "#).await?;
        let (_stop, shutdown) = watch::channel(false);
        let mut mounted = storage.clone();
        mounted.dispatch_enabled = false;
        let runtime = units::DispatchRuntime::new(mounted.pool.clone(), shutdown);
        let router = units::router(
            mounted,
            Arc::default(),
            Arc::new(Notify::new()),
            units::Original::Disabled,
            runtime,
        );
        let mut lock = storage.pool.begin().await?;
        sqlx::query("LOCK TABLE factory_board_items IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *lock)
            .await?;
        let request = tokio::spawn(async move {
            queue_response(router, project)
                .await
                .map_err(|error| error.to_string())
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE wait_event_type = 'Lock' \
                     AND query LIKE 'SELECT b.id::text, b.work_item_id, b.board, b.stages%')",
                )
                .fetch_one(&storage.pool)
                .await?;
                if blocked {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<(), sqlx::Error>(())
        })
        .await??;

        let mut transition = storage.pool.begin().await?;
        sqlx::query("UPDATE factory_deferred_decisions SET status = 'leased', lease_expires_at = now() + interval '1 hour', updated_at = now() WHERE idempotency_key = 'queue-snapshot-target'")
            .execute(&mut *transition)
            .await?;
        sqlx::query("UPDATE factory_work_items SET title = 'Concurrent card' WHERE id = '71000000-0000-4000-8000-000000000101'")
            .execute(&mut *transition)
            .await?;
        transition.commit().await?;
        lock.commit().await?;

        let (status, body) = request.await??;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["running"], 1);
        assert_eq!(body["claimed"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            body["claimed"][0]["decisionId"],
            "bbc2ac60-42c6-4caf-818a-a07b4c85b702"
        );
        assert_eq!(body["queuedCount"], 52);
        assert_eq!(body["queuedByLane"]["automated"], 52);
        assert_eq!(body["queuedByLane"]["interactive"], 0);
        let listed = body["queued"].as_array().map(Vec::len);
        assert_eq!(listed, Some(WAITING_LIMIT));
        let truncated = body["queuedCount"]
            .as_u64()
            .zip(listed.and_then(|count| u64::try_from(count).ok()))
            .and_then(|(total, visible)| total.checked_sub(visible));
        assert_eq!(truncated, Some(2));
        assert_eq!(
            body["queued"][0]["decisionId"],
            "bbc2ac60-42c6-4caf-818a-a07b4c85b701"
        );
        assert_eq!(body["queued"][0]["state"], "waiting");
        assert_eq!(body["queued"][0]["workItem"]["title"], "Snapshot card");
        let total = body["running"]
            .as_u64()
            .zip(body["queuedCount"].as_u64())
            .and_then(|(running, queued)| running.checked_add(queued));
        assert_eq!(total, Some(53));
        assert_eq!(body["queued"][49]["position"], 50);
        let status_after: String = sqlx::query_scalar(
            "SELECT status FROM factory_deferred_decisions WHERE idempotency_key = 'queue-snapshot-target'",
        )
        .fetch_one(&storage.pool)
        .await?;
        assert_eq!(status_after, "leased");

        drop(storage);
        db.stop().await?;
        Ok(())
    }

    async fn queue_response(
        router: Router,
        project: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let request = Request::builder()
            .uri(format!("/web/factory/projects/{project}/run-queue"))
            .header("origin", "http://localhost")
            .header("host", "localhost")
            .body(Body::empty())?;
        let response = router.oneshot(request).await?;
        let status = response.status();
        let payload = serde_json::from_slice(&to_bytes(response.into_body(), 65_536).await?)?;
        Ok((status, payload))
    }

    fn decision(id: &str, status: &str, available: DateTime<Utc>) -> Decision {
        Decision {
            id: id.into(),
            work_item_id: None,
            actor: None,
            causal_chain: None,
            decision: json!({"type": "invokeSkill"}),
            status: status.into(),
            available_at: available,
            lease_expires_at: None,
            created_at: available,
            updated_at: available,
        }
    }

    #[test]
    fn reports_leases_and_local_capacity_separately_at_time_boundaries() {
        let now = DateTime::UNIX_EPOCH;
        let minute_later = now + chrono::TimeDelta::minutes(1);
        let mut expired = decision("expired", "leased", minute_later);
        expired.lease_expires_at = Some(now);
        let mut abandoned = decision("abandoned", "leased", now);
        abandoned.lease_expires_at = None;
        let mut live = decision("live", "leased", now);
        live.lease_expires_at = Some(minute_later);
        let mut older_cause = decision("legacy-cause", "pending", now);
        older_cause.causal_chain = Some(json!("[]"));
        let rows = [
            expired,
            abandoned,
            live,
            older_cause,
            decision("due", "pending", now),
            decision("future", "retry", minute_later),
        ];
        let slots = Slots {
            automated: SlotUsage { in_use: 2, cap: 8 },
            interactive: SlotUsage { in_use: 1, cap: 2 },
        };
        let report = Queue::collect(&rows, now).body(Some(slots), &HashMap::new());
        assert_eq!(
            report["slots"],
            json!({
                "scope": "server", "inUse": 2, "cap": 8, "interactive": {"inUse": 1, "cap": 2}
            })
        );
        assert_eq!(report["running"], 1);
        assert_eq!(report["claimed"][0]["decisionId"], "live");
        assert_eq!(report["claimed"][0]["state"], "claimed");
        assert_eq!(report["queuedCount"], 4);
        assert_eq!(report["queued"][0]["decisionId"], "expired");
        assert_eq!(
            report["queued"][0]["queuedSince"],
            "1970-01-01T00:01:00.000Z"
        );
        assert_eq!(report["queued"][1]["decisionId"], "abandoned");
        assert_eq!(report["queued"][2]["decisionId"], "legacy-cause");
        assert_eq!(report["queued"][3]["decisionId"], "due");
        assert_eq!(
            Queue::collect(&rows, now).body(None, &HashMap::new())["slots"],
            Value::Null
        );
    }

    #[test]
    fn only_empty_persisted_causal_arrays_are_interactive_claims() {
        let now = DateTime::UNIX_EPOCH;
        let actor = json!({
            "type": "github",
            "human": true,
            "trusted": true,
            "factoryAuthored": false
        });
        let mut cases = [
            decision("empty-array", "pending", now),
            decision("null-chain", "pending", now),
            decision("no-chain", "pending", now),
            decision("empty-string", "pending", now),
            decision("empty-object-length", "pending", now),
        ];
        for row in &mut cases {
            row.actor = Some(actor.clone());
            row.decision = json!({"type": "sendMessage"});
        }
        cases[0].causal_chain = Some(json!([]));
        cases[1].causal_chain = Some(Value::Null);
        cases[2].causal_chain = None;
        cases[3].causal_chain = Some(json!(""));
        cases[4].causal_chain = Some(json!({"length": 0}));

        let report = Queue::collect(&cases, now).body(None, &HashMap::new());

        assert_eq!(report["queuedByLane"]["interactive"], 1);
        assert_eq!(report["queuedByLane"]["automated"], 4);
        assert_eq!(report["queued"][0]["decisionId"], "empty-array");
        assert_eq!(report["queued"][0]["lane"], "interactive");
        assert!(
            report["queued"]
                .as_array()
                .is_some_and(|rows| rows.iter().skip(1).all(|row| row["lane"] == "automated"))
        );
    }

    #[test]
    fn normalizes_persisted_queue_states_at_submillisecond_deadlines() {
        let now = DateTime::UNIX_EPOCH + chrono::TimeDelta::microseconds(500);
        let mut live = decision("live", "leased", now);
        live.lease_expires_at = Some(now + chrono::TimeDelta::microseconds(1));
        let mut expired = decision("expired", "leased", now);
        expired.lease_expires_at = Some(now - chrono::TimeDelta::microseconds(1));
        let future = decision(
            "future",
            "pending",
            now + chrono::TimeDelta::microseconds(1),
        );
        let ready = decision("ready", "retry", now);
        let rows = [live, expired, future, ready];

        let report = Queue::collect(&rows, now).body(None, &HashMap::new());

        assert_eq!(report["running"], 0);
        assert_eq!(report["claimed"], json!([]));
        assert_eq!(report["queuedCount"], 4);
        assert_eq!(report["queued"][0]["decisionId"], "live");
        assert_eq!(report["queued"][0]["state"], "waiting");
        assert_eq!(report["queued"][1]["decisionId"], "expired");
        assert_eq!(report["queued"][2]["decisionId"], "future");
        assert_eq!(report["queued"][3]["decisionId"], "ready");
    }
}
