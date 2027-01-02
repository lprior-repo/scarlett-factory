use std::sync::Arc;

use axum::Extension;
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use tokio::sync::Notify;

use super::factory_audit_write::{self, Event};
use super::factory_intake_bootstrap::ensure;
use super::factory_intake_dry_sample::decision_facts;
use super::factory_intake_order_compare::{
    PhaseKind, landing_phase, match_order, match_route_list, no_match_reason, order_for,
};
use super::factory_intake_order_routes::{OrderError, routes};
use super::factory_intake_order_store::read_order;
use super::factory_intake_registry::{RegisteredBoard, registry_snapshot};
use super::factory_intake_route_again_arrival::normalize;
use super::factory_intake_route_again_file::source_type;
use super::factory_intake_route_again_queue::enqueue;
use super::factory_intake_rules::project_not_found_body;
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{ProjectReads, native_json};

pub(super) const LOCAL: &str = "local";
type Reply = (StatusCode, Value);

pub(super) struct Placement {
    pub(super) board: String,
    pub(super) initial: String,
    pub(super) destination: String,
    pub(super) route: String,
    pub(super) cold: bool,
}

pub(super) enum Resolution {
    Placed(Placement),
    NotRouted(String),
}

#[derive(Clone, Default)]
pub(crate) struct Wake(pub(crate) Arc<Notify>);

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(wake): Extension<Wake>,
    path: Result<Path<(String, String)>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path((project, decision))) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            project_not_found_body(),
            request.headers(),
        );
    };
    match check(&storage.pool, &project, &decision, &wake, request.headers()).await {
        Ok(Some((status, body))) => native_json(status, body, request.headers()),
        Ok(None) => native_json(
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"intake_not_routed","message":"No board's intake rules match it."}),
            request.headers(),
        ),
        Err(error) => {
            tracing::error!("Native Route Again failed: {error}");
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
    let Some(resolution) = resolve(pool, project, &arrival).await? else {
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
    let mut tx = pool.begin().await?;
    source.lock(&mut tx, LOCAL, project).await?;
    let resolved: Option<bool> = sqlx::query_scalar(
        "SELECT resolved_at IS NOT NULL FROM factory_intake_decisions
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    if resolved.unwrap_or(true) {
        return Ok(Some((
            StatusCode::CONFLICT,
            json!({"error":"intake_decision_resolved","message":"This item has been filed since."}),
        )));
    }
    let pending: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM factory_deferred_decisions
         WHERE org_id = $1 AND factory_project_id = $2 AND starts_with(idempotency_key, $3)
           AND status IN ('pending', 'retry', 'leased'))",
    )
    .bind(LOCAL)
    .bind(project)
    .bind(format!("intake-route-again:{id}:"))
    .fetch_one(&mut *tx)
    .await?;
    if pending {
        tx.commit().await?;
        wake.0.notify_one();
        return Ok(Some((
            StatusCode::ACCEPTED,
            json!({"status":"queued","boardKey":placement.board,
                "phaseKey":placement.destination,"routeId":placement.route}),
        )));
    }
    if source.ownership(&mut tx, LOCAL, project).await? == SourceOwnership::Linked {
        return Ok(None);
    }
    enqueue(&mut tx, project, id, arrival.value()).await?;
    let event = Event {
        org: LOCAL,
        actor: LOCAL,
        project,
        action: "factory.intake.routed_again",
        targets: json!([{"type":"intake_decision","id":id,"name":title}]),
        metadata: json!({"sourceKey":source_key,"boardKey":placement.board,"routeId":placement.route}),
    };
    factory_audit_write::record_tx(&mut tx, event, headers)
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))?;
    tx.commit().await?;
    wake.0.notify_one();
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
    project: &str,
    arrival: &Value,
) -> Result<Option<Resolution>, OrderError> {
    resolve_for(pool, LOCAL, project, arrival, true).await
}

pub(super) async fn resolve_for(
    pool: &PgPool,
    org: &str,
    project: &str,
    arrival: &Value,
    intake_order: bool,
) -> Result<Option<Resolution>, OrderError> {
    let snapshot = registry_snapshot(pool, org, project).await?;
    let keeps_review = snapshot.keeps_review_placements();
    let (names, boards): (Vec<_>, Vec<_>) = snapshot
        .compile()
        .into_iter()
        .map(|RegisteredBoard { name, arrival }| (name, arrival))
        .unzip();
    let keys: Vec<_> = boards.iter().map(|board| board.id.clone()).collect();
    let ((rules, order), facts) = tokio::try_join!(
        async {
            ensure(pool, org, project).await?;
            tokio::try_join!(routes(pool, org, project), async {
                if intake_order {
                    Ok(read_order(pool, org, project, &keys).await?.board_keys)
                } else {
                    Ok(Vec::new())
                }
            })
        },
        async { Ok(decision_facts(pool, org, project, arrival, &boards, keeps_review).await?) },
    )?;
    let mut saved = order;
    saved.retain(|key| keys.contains(key));
    let order = order_for(&rules, &saved, &boards);
    let matched = if intake_order {
        match_order(&rules, &order, &boards, &facts)
    } else {
        match_route_list(&rules, &boards, &facts)
    };
    if let Some((rule, board)) = matched {
        let destination = landing_phase(board, rule.target.phase_key.as_deref());
        let resting = |phase: &str| board.phase_kinds.get(phase) == Some(&PhaseKind::Resting);
        let cold = resting(&board.initial_phase)
            && resting(destination)
            && board.pull_request_review.as_deref() != Some(destination)
            && board.pull_request_review.as_deref() != Some(&board.initial_phase);
        return Ok(Some(Resolution::Placed(Placement {
            board: board.id.clone(),
            initial: board.initial_phase.clone(),
            destination: destination.into(),
            route: rule.id.clone(),
            cold,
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
    Linked,
}

pub(super) struct Source<'a> {
    integration: &'static str,
    kind: &'static str,
    pub(super) key: &'a str,
}

impl<'a> Source<'a> {
    pub(super) fn from_arrival(arrival: &'a Value) -> Option<Self> {
        let source = arrival["source"].as_str()?;
        let (_, kind) = source_type(source);
        if kind == "pull-request"
            || arrival["skipRules"] == true
            || arrival.get("attachTo").is_some()
            || arrival.get("closesIssue").is_some()
            || (source == "linear-issue" && arrival["metadata"]["linearIssueId"].is_string())
        {
            return None;
        }
        Self::linked(arrival)
    }

    pub(super) fn linked(arrival: &'a Value) -> Option<Self> {
        Some(Self::new(
            arrival["source"].as_str()?,
            arrival["sourceKey"].as_str()?,
        ))
    }

    pub(super) fn new(source: &str, key: &'a str) -> Self {
        let (integration, kind) = source_type(source);
        Self {
            integration,
            kind,
            key,
        }
    }

    pub(super) async fn ownership(
        &self,
        connection: &mut PgConnection,
        org: &str,
        project: &str,
    ) -> Result<SourceOwnership, sqlx::Error> {
        let linked: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                SELECT FROM factory_work_item_sources s
                WHERE s.org_id = $1 AND s.factory_project_id = $2
                  AND s.source_key = $3 || ':' || $4 || ':' || $5
            )",
        )
        .bind(org)
        .bind(project)
        .bind(self.integration)
        .bind(self.kind)
        .bind(self.key)
        .fetch_one(connection)
        .await?;
        Ok(if linked {
            SourceOwnership::Linked
        } else {
            SourceOwnership::Unlinked
        })
    }

    pub(super) async fn lock(
        &self,
        connection: &mut PgConnection,
        org: &str,
        project: &str,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended(
                jsonb_build_array($1::text, $2::text, $3::text, $4::text, $5::text)::text, 0))",
        )
        .bind(org)
        .bind(project)
        .bind(self.integration)
        .bind(self.kind)
        .bind(self.key)
        .execute(connection)
        .await?;
        Ok(())
    }
}
