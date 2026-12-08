//! Route Again refiles only when the project's current intake-order rules find a placement.

use std::sync::Arc;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Notify;

use super::factory_audit_write::{self, Event};
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_dry_sample::decision_facts;
use super::factory_intake_order_compare::{
    PhaseKind, landing_phase, match_order, no_match_reason, order_for,
};
use super::factory_intake_order_routes::{OrderError, routes, split_pending};
use super::factory_intake_order_store::read_order;
use super::factory_intake_registry::{RegisteredBoard, registry_snapshot};
use super::factory_intake_route_again_arrival::normalize;
use super::factory_intake_route_again_file::{CanonicalJiraOrigin, source_type};
use super::factory_intake_route_again_queue::enqueue;
use super::factory_intake_rules::project_not_found_body;
use super::factory_metrics_storage::SplitWindow;
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{Original, ProjectReads, native_json, original};

pub(super) const LOCAL: &str = "local";
type Reply = (StatusCode, Value);

pub(super) struct Placement {
    pub(super) board: String,
    pub(super) initial: String,
    pub(super) destination: String,
    pub(super) route: String,
    pub(super) cold: bool,
    resting_phases: Vec<String>,
}

pub(super) enum Resolution {
    Placed(Placement),
    NotRouted(String),
}

#[derive(Clone, Default)]
pub(crate) struct Wake(pub(crate) Arc<Notify>);

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    Extension(wake): Extension<Wake>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    if matches!(&original, Original::Comparison(_)) {
        return original::proxy(State(original), request).await;
    }
    let Ok(Path((project, decision))) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            project_not_found_body(),
            request.headers(),
        );
    };
    match check(
        &storage.pool,
        &storage.split_window,
        &project,
        &decision,
        &wake,
        request.headers(),
    )
    .await
    {
        Ok(Some((status, body))) => native_json(status, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"intake_not_routed","message":"No board's intake rules match it."}),
            request.headers(),
        ),
        Err(error) => {
            eprintln!("Native Route Again failed: {error}");
            native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            )
        }
    }
}

async fn check(
    pool: &PgPool,
    window: &SplitWindow,
    project: &str,
    id: &str,
    wake: &Wake,
    headers: &axum::http::HeaderMap,
) -> Result<Option<Reply>, OrderError> {
    if !project_exists(pool, LOCAL, project).await? {
        return Ok(Some((StatusCode::NOT_FOUND, project_not_found_body())));
    }
    let Some((arrival, resolved, source_key, title)) = pending_arrival(pool, project, id).await?
    else {
        return Ok(Some((
            StatusCode::NOT_FOUND,
            json!({"error":"intake_decision_not_found"}),
        )));
    };
    if resolved {
        return Ok(Some((
            StatusCode::CONFLICT,
            json!({"error":"intake_decision_resolved","message":"This item has been filed since."}),
        )));
    }
    let Some(resolution) = resolve(pool, window, project, &arrival).await? else {
        return Ok(None);
    };
    let placement = match resolution {
        Resolution::Placed(placement) if placement.cold => placement,
        Resolution::Placed(_) => return Ok(None),
        Resolution::NotRouted(reason) => {
            return Ok(Some((
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({"error":"intake_not_routed","message":reason}),
            )));
        }
    };
    let Ok(arrival) = normalize(arrival) else {
        return Ok(None);
    };
    let Some(source) = Source::from_arrival(arrival.value()) else {
        return Ok(None);
    };
    let mut connection = pool.acquire().await?;
    match source.ownership(&mut connection, project).await? {
        SourceOwnership::Unlinked => {}
        SourceOwnership::JiraAlias if retains_jira_alias(arrival.value()) => {}
        SourceOwnership::Linked
            if source
                .canonical_jira_origin(&mut connection, project, &placement, arrival.value())
                .await?
                .is_some() => {}
        SourceOwnership::JiraAlias | SourceOwnership::Linked => return Ok(None),
    }
    drop(connection);
    enqueue(pool, project, id, arrival.value()).await?;
    wake.0.notify_one();
    let event = Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.intake.routed_again",
        targets: json!([{"type":"intake_decision","id":id,"name":title}]),
        metadata: json!({"sourceKey":source_key,"boardKey":placement.board,"routeId":placement.route}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native Route Again audit failed: {error}");
    }
    Ok(Some((
        StatusCode::ACCEPTED,
        json!({
            "status":"queued","boardKey":placement.board,
            "phaseKey":placement.destination,"routeId":placement.route
        }),
    )))
}

async fn pending_arrival(
    pool: &PgPool,
    project: &str,
    id: &str,
) -> Result<Option<(Value, bool, Option<String>, String)>, sqlx::Error> {
    if !is_uuid(id) {
        return Ok(None);
    }
    // SQL NULL and falsey JSON arrivals both count as missing to the original route.
    sqlx::query_as(
        "SELECT arrival, resolved_at IS NOT NULL, source_key, title FROM factory_intake_decisions
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::text::uuid
           AND outcome = 'not_routed' AND arrival::jsonb NOT IN ('null', 'false', '0', '\"\"')",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(id)
    .fetch_optional(pool)
    .await
}

pub(super) async fn resolve(
    pool: &PgPool,
    window: &SplitWindow,
    project: &str,
    arrival: &Value,
) -> Result<Option<Resolution>, OrderError> {
    if split_pending(window) {
        return Ok(None);
    }
    let snapshot = registry_snapshot(pool, LOCAL, project).await?;
    let keeps_review = snapshot.keeps_review_placements();
    let (names, boards): (Vec<_>, Vec<_>) = snapshot
        .compile()
        .into_iter()
        .map(|RegisteredBoard { name, arrival }| (name, arrival))
        .unzip();
    let keys: Vec<_> = boards.iter().map(|board| board.id.clone()).collect();
    let ((rules, order), facts) = tokio::try_join!(
        async {
            ensure(pool, LOCAL, project).await?;
            tokio::try_join!(routes(pool, LOCAL, project), async {
                Ok(read_order(pool, LOCAL, project, &keys).await?)
            })
        },
        async { Ok(decision_facts(pool, LOCAL, project, arrival, &boards, keeps_review).await?) },
    )?;
    // Unlike fresh ingress, Route Again must never use the route-list fallback.
    let mut saved = order.board_keys;
    saved.retain(|key| keys.contains(key));
    let order = order_for(&rules, &saved, &boards);
    if let Some((rule, board)) = match_order(&rules, &order, &boards, &facts) {
        let destination = landing_phase(board, rule.target.phase_key.as_deref());
        let resting = |phase: &str| board.phase_kinds.get(phase) == Some(&PhaseKind::Resting);
        let cold = resting(&board.initial_phase)
            && resting(destination)
            && board.pull_request_review.as_deref() != Some(destination)
            && board.pull_request_review.as_deref() != Some(&board.initial_phase);
        let resting_phases = if cold && board.id == "work" {
            board
                .phase_kinds
                .iter()
                .filter_map(|(phase, kind)| (*kind == PhaseKind::Resting).then_some(phase.clone()))
                .collect()
        } else {
            Vec::new()
        };
        return Ok(Some(Resolution::Placed(Placement {
            board: board.id.clone(),
            initial: board.initial_phase.clone(),
            destination: destination.into(),
            route: rule.id.clone(),
            cold,
            resting_phases,
        })));
    }
    let checked: Vec<_> = order
        .iter()
        .filter_map(|key| {
            boards
                .iter()
                .zip(&names)
                .find_map(|(board, name)| (board.id == *key).then_some(name.as_str()))
        })
        .collect();
    Ok(Some(Resolution::NotRouted(no_match_reason(&checked))))
}

#[derive(PartialEq, Eq)]
pub(super) enum SourceOwnership {
    Unlinked,
    JiraAlias,
    Linked,
}

pub(super) fn retains_jira_alias(arrival: &Value) -> bool {
    // An open event can reopen a closed source. That provider write is not a receipt-only action.
    arrival["metadata"]["state"].as_str() != Some("open")
}

pub(super) struct Source<'a> {
    integration: &'static str,
    kind: &'static str,
    pub(super) key: &'a str,
}

impl<'a> Source<'a> {
    pub(super) fn from_arrival(arrival: &'a Value) -> Option<Self> {
        let source = arrival["source"].as_str()?;
        let (integration, kind) = source_type(source);
        // Pull-request provenance, Linear aliases, and explicit placement have separate effects.
        if kind == "pull-request"
            || arrival["skipRules"] == true
            || arrival.get("attachTo").is_some()
            || arrival.get("closesIssue").is_some()
            || (source == "linear-issue" && arrival["metadata"]["linearIssueId"].is_string())
        {
            return None;
        }
        Some(Self {
            integration,
            kind,
            key: arrival["sourceKey"].as_str()?,
        })
    }

    pub(super) async fn ownership(
        &self,
        connection: &mut PgConnection,
        project: &str,
    ) -> Result<SourceOwnership, sqlx::Error> {
        // Lookup uses the stored key, but the original compares against the projected *origin*.
        // With a different integration id it returns without filing or resolving the arrival.
        let alias: Option<bool> = sqlx::query_scalar(
            "SELECT CASE WHEN count(*) > 0 THEN count(*) = 1 AND bool_and(
                CASE WHEN $3 = 'jira' AND $4 = 'issue' AND s.provider = $3
                    AND s.source_type = $4 AND s.external_id = $4 || ':' || $5
                    AND s.role IS DISTINCT FROM 'attached' AND s.integration_id <> $3
                    AND coalesce(s.workspace_id, '') = ''
                THEN EXISTS (
                    SELECT FROM factory_board_items b JOIN factory_work_items w
                      ON w.id::text = b.work_item_id AND w.org_id = b.org_id
                     AND w.factory_project_id = b.factory_project_id
                    WHERE b.org_id = s.org_id AND b.factory_project_id = s.factory_project_id
                      AND b.work_item_id = s.work_item_id
                ) AND NOT EXISTS (
                    SELECT FROM factory_work_item_sources other WHERE other.work_item_id = s.work_item_id
                      AND other.role IS DISTINCT FROM 'attached'
                      AND (other.created_at, other.id) < (s.created_at, s.id)
                )
                ELSE false END)
            END FROM factory_work_item_sources s
            WHERE s.org_id = $1 AND s.factory_project_id = $2
              AND s.source_key = $3 || ':' || $4 || ':' || $5",
        )
        .bind(LOCAL)
        .bind(project)
        .bind(self.integration)
        .bind(self.kind)
        .bind(self.key)
        .fetch_one(connection)
        .await?;
        Ok(match alias {
            None => SourceOwnership::Unlinked,
            Some(true) => SourceOwnership::JiraAlias,
            Some(false) => SourceOwnership::Linked,
        })
    }

    /// An existing origin stays put when dispatch's initial placement was requested on Work.
    pub(super) async fn canonical_jira_origin(
        &self,
        connection: &mut PgConnection,
        project: &str,
        site: &Placement,
        arrival: &Value,
    ) -> Result<Option<CanonicalJiraOrigin>, sqlx::Error> {
        if (self.integration, self.kind) != ("jira", "issue")
            || site.board != "work"
            || !site.cold
            || site.destination != site.initial
            || arrival["board"].as_str() != Some(site.board.as_str())
            || arrival["stage"].as_str() != Some(site.initial.as_str())
        {
            return Ok(None);
        }
        // Board-owned facts would require a different write and can change card revision.
        if arrival["metadata"].as_object().is_some_and(|metadata| {
            metadata
                .keys()
                .any(|key| !super::factory_work_item_wire::owns_provider_key("jira", "issue", key))
        }) {
            return Ok(None);
        }
        sqlx::query_as(
            "SELECT s.id::text AS source, b.id::text AS card, s.metadata
             FROM factory_work_item_sources s
             JOIN factory_board_items b ON b.org_id = s.org_id
                AND b.factory_project_id = s.factory_project_id AND b.work_item_id = s.work_item_id
             JOIN factory_work_items w ON w.id::text = b.work_item_id AND w.org_id = b.org_id
                AND w.factory_project_id = b.factory_project_id
             WHERE s.org_id = $1 AND s.factory_project_id = $2
                AND s.provider = 'jira' AND s.integration_id = 'jira' AND s.source_type = 'issue'
                AND s.workspace_id IS NULL AND s.role IS DISTINCT FROM 'attached'
                AND s.external_id = 'issue:' || $3 AND s.source_key = 'jira:issue:' || $3
                AND b.board = 'work' AND b.stages = jsonb_build_array(b.stages->>0)
                AND b.stages->>0 = ANY($4::text[])
                AND b.metadata->>'factoryRuleMaterializationKey' IS NULL
                AND s.metadata->>'factoryRuleMaterializationKey' IS NULL
                AND (s.metadata IS NULL OR jsonb_typeof(s.metadata) = 'object')
                AND NOT EXISTS (
                    SELECT FROM factory_work_item_sources other WHERE other.work_item_id = s.work_item_id
                      AND other.role IS DISTINCT FROM 'attached'
                      AND (other.created_at, other.id) < (s.created_at, s.id)
                )
             FOR NO KEY UPDATE OF b, s",
        )
        .bind(LOCAL)
        .bind(project)
        .bind(self.key)
        .bind(&site.resting_phases)
        .fetch_optional(connection)
        .await
    }

    pub(super) async fn lock(
        &self,
        connection: &mut PgConnection,
        project: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended(
                jsonb_build_array($1::text, $2::text, $3::text, $4::text, $5::text)::text, 0))",
        )
        .bind(LOCAL)
        .bind(project)
        .bind(self.integration)
        .bind(self.kind)
        .bind(self.key)
        .execute(connection)
        .await?;
        Ok(())
    }
}
