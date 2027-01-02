use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use axum::Extension;
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::Response;
use serde::Deserialize;
use serde_json::json;
use sqlx::{PgConnection, PgPool};

use super::attention_receipts::project_exists;
use super::audit_write;
use super::decision_list::{
    DECISION_COLUMNS, Decision, ReadError, work_board_ready, work_roles,
};
use super::decision_retry;
use super::projects::is_uuid;
use super::request_auth::resolve_request_auth;
use super::agent_controller::TurnRuntime;
use super::{ProjectReads, native_json, native_raw_json};

static APPROVE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'pending', attempts = 0, \
         available_at = date_trunc('milliseconds', statement_timestamp()), \
         approved_at = date_trunc('milliseconds', statement_timestamp()), approved_by = $4, \
         updated_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'proposed' \
         RETURNING {DECISION_COLUMNS}"
    )
});
static DISMISS: LazyLock<String> = LazyLock::new(|| {
    format!(
        "UPDATE factory_deferred_decisions SET status = 'dismissed', \
         updated_at = date_trunc('milliseconds', statement_timestamp()), \
         completed_at = date_trunc('milliseconds', statement_timestamp()) \
         WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid AND status = 'proposed' \
         RETURNING {DECISION_COLUMNS}"
    )
});

#[derive(Clone, Copy)]
pub(super) enum Action {
    Approve,
    Dismiss,
    Retry,
}

impl Action {
    fn audit_action(self) -> Option<&'static str> {
        match self {
            Self::Approve => Some("factory.run.approved"),
            Self::Dismiss => Some("factory.run.dismissed"),
            Self::Retry => Some("factory.run.retry"),
        }
    }
}

#[derive(Deserialize)]
pub(super) struct DecisionPath {
    id: String,
    decision_id: String,
}

pub(super) enum Refusal {
    MissingProject,
    InvalidDecision,
    NotApplicable,
    Stale,
    AlreadyStarted,
    SpendingPolicyRequired,
    NeedsMigration,
    ManualRetryUnarmed,
    KickoffPending,
}

type Settlement = Result<(Decision, Vec<u8>), Refusal>;

pub(super) async fn handle(
    Extension(storage): Extension<ProjectReads>,
    Extension(turns): Extension<Arc<TurnRuntime>>,
    Extension(action): Extension<Action>,
    path: Result<Path<DecisionPath>, PathRejection>,
    request: Request,
) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(_) => {
            return native_json(
                StatusCode::UNAUTHORIZED,
                json!({"error":"unauthorized"}),
                request.headers(),
            );
        }
    };
    let Ok(Path(path)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            request.headers(),
        );
    };
    if request.extensions().get::<super::contract::ApiPrincipal>().is_some_and(|principal| {
        !uuid::Uuid::parse_str(&path.id).is_ok_and(|id| principal.allows_project(id))
    }) {
        return native_json(StatusCode::NOT_FOUND, json!({"error":"Project not found"}), request.headers());
    }
    let (status, body) = match settle(
        &storage.pool,
        &path,
        action,
        &auth.org_id,
        &auth.user_id,
        turns.has_funding_policy(),
    )
    .await
    {
        Ok(Err(Refusal::MissingProject)) => {
            (StatusCode::NOT_FOUND, json!({"error":"Project not found"}))
        }
        Ok(Err(Refusal::InvalidDecision)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!({"error":"invalid_decision_id"}),
        ),
        Ok(Err(Refusal::NotApplicable)) => {
            let code = match action {
                Action::Approve | Action::Dismiss => "decision_not_proposed",
                Action::Retry => "decision_not_retryable",
            };
            (StatusCode::CONFLICT, json!({"error": code}))
        }
        Ok(Err(Refusal::Stale)) => (
            StatusCode::CONFLICT,
            json!({"error":"decision_stale","message":"This decision no longer matches the current work-item revision."}),
        ),
        Ok(Err(Refusal::AlreadyStarted)) => (
            StatusCode::CONFLICT,
            json!({"error":"decision_already_started","message":"This decision already has a run; retry it from the current failure instead."}),
        ),
        Ok(Err(Refusal::KickoffPending)) => (
            StatusCode::CONFLICT,
            json!({"error":"decision_kickoff_pending","message":"This work item already has a pending run kickoff."}),
        ),
        Ok(Err(Refusal::SpendingPolicyRequired)) => (
            StatusCode::CONFLICT,
            json!({"error":"spending_policy_required","message":"Configure a spending policy before retrying this work-item run."}),
        ),
        Ok(Err(Refusal::ManualRetryUnarmed)) => (
            StatusCode::CONFLICT,
            json!({"error":"manual_run_not_armed","message":"Arm this work item before retrying its run."}),
        ),
        Ok(Err(Refusal::NeedsMigration)) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
                request.headers(),
            );
        }
        Ok(Ok((decision, body))) => {
            if let Some(event) = action.audit_action() {
                record_consent(
                    &storage.pool,
                    &auth.org_id,
                    &auth.user_id,
                    &path.id,
                    &decision,
                    event,
                    request.headers(),
                )
                .await;
            }
            return native_raw_json(StatusCode::OK, body, request.headers());
        }
        Err(error) => {
            tracing::error!("Native decision action failed: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
            )
        }
    };
    native_json(status, body, request.headers())
}

async fn record_consent(
    pool: &PgPool,
    org: &str,
    actor: &str,
    project: &str,
    decision: &Decision,
    action: &str,
    headers: &HeaderMap,
) {
    let target = match decision.work_item_id.as_deref() {
        Some(id) => json!({"type":"work_item","id":id}),
        None => json!({"type":"rule_decision","id":decision.id}),
    };
    if let Err(error) = audit_write::record(
        pool,
        audit_write::Event {
            org,
            actor,
            project,
            action,
            targets: json!([target]),
            metadata: decision.audit_metadata(),
        },
        headers,
    )
    .await
    {
        tracing::error!("Native decision consent audit failed: {error}");
    }
}

async fn settle(
    pool: &PgPool,
    path: &DecisionPath,
    action: Action,
    org: &str,
    actor: &str,
    funding_policy_configured: bool,
) -> Result<Settlement, ReadError> {
    if !is_uuid(&path.id) {
        return Ok(Err(Refusal::MissingProject));
    }
    let mut tx = pool.begin().await?;
    if !project_exists(&mut tx, org, &path.id).await? {
        return Ok(Err(Refusal::MissingProject));
    }
    if !is_uuid(&path.decision_id) {
        return Ok(Err(Refusal::InvalidDecision));
    }
    let decision = match action {
        Action::Approve | Action::Dismiss => {
            if matches!(action, Action::Approve) {
                match approval_gate(&mut tx, org, &path.id, &path.decision_id).await? {
                    ApprovalGate::Ready => {}
                    ApprovalGate::Stale => {
                        tx.rollback().await?;
                        return Ok(Err(Refusal::Stale));
                    }
                    ApprovalGate::AlreadyStarted => {
                        tx.rollback().await?;
                        return Ok(Err(Refusal::AlreadyStarted));
                    }
                }
            }
            if !work_board_ready(&mut tx, org, &path.id).await? {
                return Ok(Err(Refusal::NeedsMigration));
            }
            let statement = if matches!(action, Action::Approve) {
                &*APPROVE
            } else {
                &*DISMISS
            };
            let proposal_actor = matches!(action, Action::Approve).then_some(actor);
            let Some(decision) =
                settle_proposal(&mut tx, path, statement, org, proposal_actor).await?
            else {
                return Ok(Err(Refusal::NotApplicable));
            };
            if matches!(action, Action::Approve) {
                if let Some(card_id) = decision.work_item_id.as_deref()
                    && !arm_card(&mut tx, org, &path.id, card_id, &decision).await?
                {
                    tx.rollback().await?;
                    return Ok(Err(Refusal::NeedsMigration));
                }
                grant_manual_consent(&mut tx, org, actor, &path.id, &decision.id).await?;
            }
            decision
        }
        Action::Retry => {
            match decision_retry::retry(
                &mut tx,
                org,
                actor,
                &path.id,
                &path.decision_id,
                funding_policy_configured,
            )
            .await?
            {
                Ok(decision) => decision,
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
    };
    let roles = if decision.needs_work_role() {
        work_roles(&mut tx, org, &path.id).await?
    } else {
        HashMap::new()
    };
    let body = decision.action_response(&roles)?;
    tx.commit().await?;
    Ok(Ok((decision, body)))
}

async fn settle_proposal(
    connection: &mut PgConnection,
    path: &DecisionPath,
    statement: &str,
    org: &str,
    actor: Option<&str>,
) -> Result<Option<Decision>, sqlx::Error> {
    let mut query = sqlx::query_as::<_, Decision>(statement)
        .bind(org)
        .bind(&path.id)
        .bind(&path.decision_id);
    if let Some(actor) = actor {
        query = query.bind(actor);
    }
    let decision = query.fetch_optional(&mut *connection).await?;
    if decision.is_some() {
        sqlx::query(
            "DELETE FROM attention_receipts WHERE org_id = $1 AND factory_project_id = $2 \
             AND kind = 'automation-proposed' AND source_id = $3 AND occurrence = 0",
        )
        .bind(org)
        .bind(&path.id)
        .bind(&path.decision_id)
        .execute(connection)
        .await?;
    }
    Ok(decision)
}

#[derive(Clone, Copy)]
enum ApprovalGate {
    Ready,
    Stale,
    AlreadyStarted,
}

async fn approval_gate(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    decision_id: &str,
) -> Result<ApprovalGate, sqlx::Error> {
    let (stale, started): (bool, bool) = sqlx::query_as(
        "WITH candidate AS MATERIALIZED (\
             SELECT d.id, d.org_id, d.factory_project_id, d.work_item_id, d.delivery_generation, \
                    d.evaluation_id, d.decision FROM factory_deferred_decisions d \
             WHERE d.org_id = $1 AND d.factory_project_id = $2 AND d.id = $3::uuid \
               AND d.status = 'proposed' AND d.work_item_id IS NOT NULL \
               AND d.decision->>'type' IN ('invokeSkill', 'sendMessage') FOR UPDATE OF d\
         ), card AS MATERIALIZED (\
             SELECT b.id, b.revision FROM candidate d \
             JOIN factory_board_items b ON b.id::text = d.work_item_id \
               AND b.org_id = d.org_id AND b.factory_project_id = d.factory_project_id \
             FOR UPDATE OF b\
         ) SELECT EXISTS (\
             SELECT 1 FROM candidate d \
             LEFT JOIN card b ON b.id::text = d.work_item_id \
             LEFT JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id \
             LEFT JOIN factory_rule_ingress i ON i.id::text = e.ingress_id \
               AND i.org_id = d.org_id AND i.factory_project_id = d.factory_project_id \
             WHERE b.id IS NULL OR (i.result->>'revision' IS NOT NULL AND (\
                 i.result->>'itemId' IS DISTINCT FROM d.work_item_id \
                 OR i.result->>'revision' IS DISTINCT FROM b.revision::text \
                 OR (i.result->'decisions' @> jsonb_build_array(d.decision)) IS NOT TRUE))\
         ), EXISTS (\
             SELECT 1 FROM candidate d WHERE EXISTS (\
                 SELECT 1 FROM factory_pending_starts s WHERE s.org_id = d.org_id \
                   AND s.factory_project_id = d.factory_project_id \
                   AND s.kickoff_key = 'decision:' || d.id::text || ':' || COALESCE(d.delivery_generation, 0)::text\
             ) OR EXISTS (\
                 SELECT 1 FROM factory_open_runs r WHERE r.org_id = d.org_id \
                   AND r.factory_project_id = d.factory_project_id \
                   AND r.work_item_id = d.work_item_id AND r.end_reason IS NULL \
                   AND r.ended_at IS NULL AND r.closed_at IS NULL\
             )\
         )",
    )
    .bind(org)
    .bind(project)
    .bind(decision_id)
    .fetch_one(&mut *connection)
    .await?;
    Ok(if started {
        ApprovalGate::AlreadyStarted
    } else if stale {
        ApprovalGate::Stale
    } else {
        ApprovalGate::Ready
    })
}

async fn grant_manual_consent(
    connection: &mut PgConnection,
    org: &str,
    actor: &str,
    project: &str,
    decision_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_manual_run_consents \
         (org_id, factory_project_id, decision_id, delivery_generation, actor_id, authorized_revision) \
         SELECT d.org_id, d.factory_project_id, d.id, COALESCE(d.delivery_generation, 0), $4, b.revision \
         FROM factory_deferred_decisions d JOIN factory_board_items b \
           ON b.id::text = d.work_item_id AND b.org_id = d.org_id \
           AND b.factory_project_id = d.factory_project_id \
         JOIN factory_rule_evaluations e ON e.id::text = d.evaluation_id \
         JOIN factory_rule_ingress i ON i.id::text = e.ingress_id \
           AND i.org_id = d.org_id AND i.factory_project_id = d.factory_project_id \
         WHERE d.org_id = $1 AND d.factory_project_id = $2 \
           AND d.id = $3::uuid AND d.status = 'pending' AND d.approved_by = $4 \
           AND d.work_item_id IS NOT NULL AND b.autonomy_armed_at IS NOT NULL \
           AND d.decision->>'type' IN ('invokeSkill', 'sendMessage') \
           AND i.result->>'itemId' = d.work_item_id AND i.result->>'revision' = b.revision::text \
           AND i.result->'decisions' @> jsonb_build_array(d.decision) \
         ON CONFLICT (org_id, factory_project_id, decision_id, delivery_generation) DO NOTHING",
    )
    .bind(org)
    .bind(project)
    .bind(decision_id)
    .bind(actor)
    .execute(connection)
    .await?;
    Ok(())
}

async fn arm_card(
    connection: &mut PgConnection,
    org: &str,
    project: &str,
    card_id: &str,
    decision: &Decision,
) -> Result<bool, sqlx::Error> {
    let card = sqlx::query_as::<_, (bool, bool, bool)>(
        "SELECT b.autonomy_armed_at IS NOT NULL, w.id IS NOT NULL, \
         (b.board IS NOT NULL AND b.board <> 'review') \
         FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
           AND w.org_id = b.org_id AND w.factory_project_id = b.factory_project_id \
         WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id = $3::uuid FOR UPDATE OF b",
    )
    .bind(org)
    .bind(project)
    .bind(card_id)
    .fetch_optional(&mut *connection)
    .await?;
    let Some((armed, has_work, persisted_board)) = card else {
        return Ok(true);
    };
    if !has_work {
        return Ok(false);
    }
    if !armed {
        if !persisted_board {
            return Ok(false);
        }
        sqlx::query(
            "UPDATE factory_board_items SET autonomy_armed_at = $4, \
             changed_at = GREATEST(date_trunc('milliseconds', clock_timestamp()), \
               date_trunc('milliseconds', changed_at) + interval '1 millisecond') \
             WHERE org_id = $1 AND factory_project_id = $2 AND id = $3::uuid",
        )
        .bind(org)
        .bind(project)
        .bind(card_id)
        .bind(decision.updated_at)
        .execute(connection)
        .await?;
    }
    Ok(true)
}
