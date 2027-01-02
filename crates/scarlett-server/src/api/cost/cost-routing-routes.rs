#![forbid(unsafe_code)]

use std::sync::Arc;

use axum::{
    Extension,
    extract::{Path, Request, rejection::PathRejection},
    http::Method,
    response::Response,
};
use jiff::Timestamp;
use scarlett_runtime::pg::{
    cost_approvals::{self, CostApproval, CostApprovalDecision},
    cost_control::{self, CostError},
    cost_routing::{self, ProjectRouting, RoutingApproval, RoutingDismissal, RoutingRecommendation},
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{
    ApprovalPath, RecommendationPath, RouteResult, Scope, approval_path, authorize, body, database,
    idempotency_key, invalid_query, iso, map_approval_error, map_routing_error, method_not_allowed,
    missing, model_catalog_error, model_not_eligible, mutation_response, page, project_not_found,
    project_path, recommendation_path, replay, request_hash, revision, string,
};
use super::super::{CustomProviders, ProjectReads, models_route};

fn to_value<T: Serialize>(value: &T) -> RouteResult<Value> {
    serde_json::to_value(value).map_err(|_| database())
}

fn decimal(value: i64) -> Value {
    Value::String(value.to_string())
}

fn optional_decimal(value: Option<i64>) -> Value {
    value.map_or(Value::Null, decimal)
}

fn target_json(model: &str, tier: Option<&str>) -> Value {
    json!({"tier": tier, "model": model})
}

pub(super) fn recommendation_json(
    recommendation: &RoutingRecommendation,
) -> RouteResult<Value> {
    let current = &recommendation.current;
    let proposed = &recommendation.proposed;
    let evidence = &recommendation.evidence;
    Ok(json!({
        "recommendationId": recommendation.recommendation_id,
        "revision": recommendation.revision,
        "status": recommendation.status,
        "taskType": recommendation.task_type,
        "repoArea": recommendation.repo_area,
        "current": target_json(&current.model, current.tier.as_deref()),
        "proposed": target_json(&proposed.model, proposed.tier.as_deref()),
        "reasonCodes": recommendation.reason_codes,
        "evidence": {
            "from": evidence.from.map(iso),
            "to": evidence.to.map(iso),
            "samples": evidence.samples,
            "escalationRate": (evidence.samples > 0).then_some(evidence.escalation_rate),
            "spend": evidence.spend_micro_usd.map(|value| json!({"microUsd": decimal(value)})),
            "costPerOutcomePoint": Value::Null,
        },
        "createdAt": iso(recommendation.created_at),
    }))
}

async fn attributed_evidence(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    recommendation: &RoutingRecommendation,
) -> RouteResult<Option<(i64, i64)>> {
    let row: (Option<i64>, i64) = sqlx::query_as(
        "WITH accepted AS (SELECT DISTINCT run_id FROM public.factory_accepted_goal_runs WHERE org_id=$1 AND project_id=$2), agent_calls AS (SELECT c.call_id,c.run_id,max(c.actual) AS actual FROM public.factory_agent_calls c JOIN accepted a ON a.run_id=c.run_id LEFT JOIN public.factory_cost_budgets b ON b.id=c.budget_id WHERE c.org_id=$1 AND c.project_id=$3 AND c.provider=$4 AND c.model=$5 AND c.role=$6 AND c.state='settled' AND (c.budget_id IS NULL OR b.unit='microUsd') GROUP BY c.call_id,c.run_id), factory_calls AS (SELECT a.run_id,t.actual_microusd AS actual FROM accepted a JOIN public.factory_open_runs r ON r.kickoff_id=a.run_id AND r.org_id=$1 AND r.factory_project_id=$2 AND r.role=$6 JOIN public.factory_pending_starts s ON s.org_id=r.org_id AND s.factory_project_id=r.factory_project_id AND s.binding_id=r.binding_id AND r.kickoff_id LIKE 'factory-kickoff:'||s.id::text||':%' JOIN public.factory_work_item_funding_tickets t ON t.pending_start_id=s.id AND t.org_id=$1 AND t.factory_project_id=$2 AND t.attempt_ordinal=substring(r.kickoff_id from ':([0-9]+)$')::bigint WHERE t.provider=$4 AND t.model=$5 AND t.status='settled' AND t.actual_microusd IS NOT NULL), workflow_calls AS (SELECT a.run_id,c.actual FROM accepted a JOIN public.scarlett_api_runs r ON r.org=$1 AND r.project_id=$2 AND r.run_id::text=a.run_id JOIN flow.model_receipt m ON m.run_id=r.run_id AND m.provider=$4 AND m.model=$5 JOIN public.factory_cost_calls c ON c.org_id=$1 AND c.project_id=$3 AND c.external_reference=a.run_id AND c.role=$6 AND c.state='settled' JOIN public.factory_cost_budgets b ON b.id=c.budget_id AND b.unit='microUsd' GROUP BY a.run_id,c.id,c.actual), calls AS (SELECT run_id,actual FROM agent_calls UNION ALL SELECT run_id,actual FROM factory_calls UNION ALL SELECT run_id,actual FROM workflow_calls) SELECT sum(actual)::bigint,count(DISTINCT run_id)::bigint FROM calls",
    ).bind(&scope.org).bind(scope.project.to_string()).bind(scope.project)
        .bind(&recommendation.proposed.provider).bind(&recommendation.proposed.model)
        .bind(&recommendation.task_type).fetch_one(&mut **tx).await.map_err(|_| database())?;
    Ok(row.0.map(|spend| (spend, row.1)))
}

async fn recommendation_with_evidence(
    tx: &mut Transaction<'_, Postgres>, scope: &Scope, recommendation: &RoutingRecommendation,
) -> RouteResult<Value> {
    let mut value = recommendation_json(recommendation)?;
    if let Some((spend, outcomes)) = attributed_evidence(tx, scope, recommendation).await? {
        value["evidence"]["costPerOutcomePoint"] = json!({"microUsd":spend.to_string(),"outcomePoints":outcomes.to_string()});
    }
    Ok(value)
}

pub(super) fn approval_json(approval: &CostApproval) -> RouteResult<Value> {
    let mut value = to_value(approval)?;
    let object = value.as_object_mut().ok_or_else(database)?;
    for name in ["currentLimit", "requestedLimit"] {
        let amount = object
            .get(name)
            .and_then(Value::as_i64)
            .ok_or_else(database)?;
        object.insert(name.into(), decimal(amount));
    }
    if let Some(spent) = object.get("spent").and_then(Value::as_i64) {
        object.insert("spent".into(), decimal(spent));
    }
    let current = approval.current_limit;
    let requested = approval.requested_limit;
    object.insert("delta".into(), decimal(requested.saturating_sub(current)));
    object.remove("periodFrom");
    object.remove("periodTo");
    object.insert(
        "period".into(),
        json!({"name": approval.period, "from": iso(approval.period_from), "to": iso(approval.period_to)}),
    );
    Ok(value)
}

pub(crate) async fn recommendations(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return method_not_allowed(request.headers(), "GET");
    }
    let headers = request.headers().clone();
    let result = async move {
        let project = project_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let (status, before, limit) = page(&request, &["pending", "applied", "dismissed"])?;
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        let (rows, next) = cost_routing::list_recommendations(
            &mut tx,
            &scope.org,
            scope.project,
            status.as_deref(),
            before,
            limit,
        )
        .await
        .map_err(map_routing_error)?;
        let mut recommendations = Vec::with_capacity(rows.len());
        for row in &rows {
            recommendations.push(recommendation_with_evidence(&mut tx, &scope, row).await?);
        }
        tx.commit().await.map_err(|_| database())?;
        Ok(json!({"recommendations": recommendations, "nextCursor": next}))
    }
    .await;
    mutation_response(result, &headers)
}

pub(crate) async fn approvals(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return method_not_allowed(request.headers(), "GET");
    }
    let headers = request.headers().clone();
    let result = async move {
        let project = project_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let (status, before, limit) = page(
            &request,
            &["pending", "approved", "dismissed", "expired"],
        )?;
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        let (rows, next) = cost_approvals::list_approvals(
            &mut tx,
            &scope.org,
            scope.project,
            status.as_deref(),
            before,
            limit,
        )
        .await
        .map_err(map_approval_error)?;
        tx.commit().await.map_err(|_| database())?;
        let approvals = rows.iter().map(approval_json).collect::<RouteResult<Vec<_>>>()?;
        Ok(json!({"approvals": approvals, "nextCursor": next}))
    }
    .await;
    mutation_response(result, &headers)
}

fn routing_json(routing: &ProjectRouting) -> RouteResult<Value> {
    Ok(json!({
        "role": routing.role,
        "provider": routing.provider,
        "model": routing.model,
        "tier": routing.tier,
        "recommendationId": routing.recommendation_id,
        "revision": routing.revision,
        "updatedAt": iso(routing.updated_at),
        "confidence": Value::Null,
    }))
}

pub(crate) async fn project_routing(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return method_not_allowed(request.headers(), "GET");
    }
    let headers = request.headers().clone();
    let result = async move {
        let project = project_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        if request.uri().query().is_some() {
            return Err(invalid_query());
        }
        let at = Timestamp::now();
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        let revision = cost_control::project_revision(&mut tx, &scope.org, scope.project)
            .await
            .map_err(map_routing_error)?;
        let rows = cost_routing::list_project_routing(&mut tx, &scope.org, scope.project, 100)
            .await
            .map_err(map_routing_error)?;
        let mut entries = Vec::with_capacity(rows.len());
        for routing in &rows {
            let mut entry = routing_json(routing)?;
            let recommendation = recommendation_for_routing(&mut tx, &scope, routing).await?;
            if let Some(recommendation) = recommendation {
                let object = entry.as_object_mut().ok_or_else(database)?;
                object.insert("status".into(), json!(recommendation.status));
                object.insert("reasonCodes".into(), json!(recommendation.reason_codes));
                object.insert("evidence".into(), recommendation_with_evidence(&mut tx, &scope, &recommendation).await?["evidence"].clone());
            }
            entries.push(entry);
        }
        tx.commit().await.map_err(|_| database())?;
        Ok(json!({
            "projectId": scope.project,
            "revision": revision,
            "entries": entries,
            "asOf": iso(at),
        }))
    }
    .await;
    mutation_response(result, &headers)
}

async fn recommendation_for_routing(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    routing: &ProjectRouting,
) -> RouteResult<Option<RoutingRecommendation>> {
    cost_routing::get_recommendation(
        tx,
        &scope.org,
        scope.project,
        routing.recommendation_id,
    )
    .await
    .map_err(map_routing_error)
}

pub(super) async fn require_project_owner(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
) -> RouteResult<()> {
    if is_project_owner(tx, scope).await? {
        Ok(())
    } else {
        Err(map_routing_error(CostError::NotOwner))
    }
}

pub(super) async fn is_project_owner(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
) -> RouteResult<bool> {
    let owner = sqlx::query_scalar::<_, String>(
        "SELECT created_by FROM projects WHERE org_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| database())?
    .ok_or_else(project_not_found)?;
    Ok(owner == scope.actor)
}

async fn require_recommendation(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    recommendation_id: Uuid,
) -> RouteResult<()> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM factory_routing_recommendations \
         WHERE org_id=$1 AND project_id=$2 AND id=$3)",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .bind(recommendation_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| database())?;
    if exists {
        Ok(())
    } else {
        Err(missing("recommendation_not_found"))
    }
}

async fn require_approval(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    approval_id: Uuid,
) -> RouteResult<()> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM factory_cost_approvals \
         WHERE org_id=$1 AND project_id=$2 AND id=$3)",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .bind(approval_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| database())?;
    if exists {
        Ok(())
    } else {
        Err(missing("approval_not_found"))
    }
}

fn proposed_model(input: &Map<String, Value>) -> RouteResult<(&str, &str)> {
    let model = string(input, "proposedModelId", 512).map_err(|_| model_not_eligible())?;
    let (provider, name) = model.split_once('/').ok_or_else(model_not_eligible)?;
    if provider.is_empty() || name.is_empty() || name.contains('/') {
        return Err(model_not_eligible());
    }
    Ok((provider, name))
}

pub(crate) async fn approve_recommendation(
    Extension(storage): Extension<ProjectReads>,
    Extension(domain): Extension<Arc<CustomProviders>>,
    path: Result<Path<RecommendationPath>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return method_not_allowed(request.headers(), "POST");
    }
    let headers = request.headers().clone();
    let result = async move {
        let (project, recommendation_id) = recommendation_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let method = request.method().clone();
        let uri_path = request.uri().path().to_owned();
        let (headers, bytes, input) = body(request).await?;
        let expected = revision(&input)?;
        let (provider, model) = proposed_model(&input)?;
        let key = idempotency_key(&headers)?;
        let hash = request_hash(&method, &uri_path, &bytes);
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        require_recommendation(&mut tx, &scope, recommendation_id).await?;
        require_project_owner(&mut tx, &scope).await?;
        if replay(&mut tx, &scope, "routing.approve", &key, &hash)
            .await
            .map_err(map_routing_error)?
            .is_some()
        {
            let response = cost_routing::approve_recommendation(
                &mut tx,
                &scope.org,
                scope.project,
                recommendation_id,
                &scope.actor,
                expected,
                provider,
                model,
                true,
                &key,
                &hash,
            )
            .await
            .map_err(map_routing_error)?;
            tx.commit().await.map_err(|_| database())?;
            return routing_approval_json(response);
        }
        tx.commit().await.map_err(|_| database())?;
        let eligible = models_route::eligible_chat_model(
            &domain,
            &storage.pool,
            &scope.org,
            scope.project,
            &scope.actor,
            provider,
            model,
        )
        .await
        .map_err(model_catalog_error)?;
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        let response = cost_routing::approve_recommendation(
            &mut tx,
            &scope.org,
            scope.project,
            recommendation_id,
            &scope.actor,
            expected,
            provider,
            model,
            eligible,
            &key,
            &hash,
        )
        .await
        .map_err(map_routing_error)?;
        tx.commit().await.map_err(|_| database())?;
        routing_approval_json(response)
    }
    .await;
    mutation_response(result, &headers)
}

pub(crate) async fn dismiss_recommendation(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<RecommendationPath>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return method_not_allowed(request.headers(), "POST");
    }
    let headers = request.headers().clone();
    let result = async move {
        let (project, recommendation_id) = recommendation_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let method = request.method().clone();
        let uri_path = request.uri().path().to_owned();
        let (headers, bytes, input) = body(request).await?;
        let expected = revision(&input)?;
        let reason = string(&input, "reason", 2_000).map_err(|_| invalid_query())?;
        let key = idempotency_key(&headers)?;
        let hash = request_hash(&method, &uri_path, &bytes);
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        require_recommendation(&mut tx, &scope, recommendation_id).await?;
        require_project_owner(&mut tx, &scope).await?;
        let response = cost_routing::dismiss_recommendation(
            &mut tx,
            &scope.org,
            scope.project,
            recommendation_id,
            &scope.actor,
            expected,
            reason,
            &key,
            &hash,
        )
        .await
        .map_err(map_routing_error)?;
        tx.commit().await.map_err(|_| database())?;
        routing_dismissal_json(response)
    }
    .await;
    mutation_response(result, &headers)
}

pub(crate) async fn approve_approval(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<ApprovalPath>, PathRejection>,
    request: Request,
) -> Response {
    approval_decision(storage, path, request, true).await
}

pub(crate) async fn dismiss_approval(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<ApprovalPath>, PathRejection>,
    request: Request,
) -> Response {
    approval_decision(storage, path, request, false).await
}

async fn approval_decision(
    storage: ProjectReads,
    path: Result<Path<ApprovalPath>, PathRejection>,
    request: Request,
    approve: bool,
) -> Response {
    if request.method() != Method::POST {
        return method_not_allowed(request.headers(), "POST");
    }
    let headers = request.headers().clone();
    let result = async move {
        let (project, approval_id) = approval_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let method = request.method().clone();
        let uri_path = request.uri().path().to_owned();
        let (headers, bytes, input) = body(request).await?;
        let expected = revision(&input)?;
        let reason = if approve {
            None
        } else {
            Some(string(&input, "reason", 1_024).map_err(|_| invalid_query())?)
        };
        let key = idempotency_key(&headers)?;
        let hash = request_hash(&method, &uri_path, &bytes);
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        require_approval(&mut tx, &scope, approval_id).await?;
        if approve {
            let response = cost_approvals::approve_approval(
                &mut tx,
                &scope.org,
                scope.project,
                approval_id,
                &scope.actor,
                expected,
                &key,
                &hash,
            )
            .await
            .map_err(map_approval_error)?;
            cost_approvals::requeue_approved_start(
                &mut tx,
                &scope.org,
                scope.project,
                approval_id,
            )
            .await
            .map_err(map_approval_error)?;
            tx.commit().await.map_err(|_| database())?;
            approval_decision_json(response)
        } else {
            let response = cost_approvals::dismiss_approval(
                &mut tx,
                &scope.org,
                scope.project,
                approval_id,
                &scope.actor,
                expected,
                reason.ok_or_else(invalid_query)?,
                &key,
                &hash,
            )
            .await
            .map_err(map_approval_error)?;
            tx.commit().await.map_err(|_| database())?;
            approval_json(&response)
        }
    }
    .await;
    mutation_response(result, &headers)
}

fn routing_approval_json(response: RoutingApproval) -> RouteResult<Value> {
    Ok(json!({
        "recommendation": recommendation_json(&response.recommendation)?,
        "routing": routing_json(&response.routing)?,
        "mappingRevision": response.routing.revision,
    }))
}

fn routing_dismissal_json(response: RoutingDismissal) -> RouteResult<Value> {
    Ok(json!({
        "recommendation": recommendation_json(&response.recommendation)?,
        "reason": response.reason,
    }))
}

fn approval_decision_json(response: CostApprovalDecision) -> RouteResult<Value> {
    Ok(json!({
        "approval": approval_json(&response.approval)?,
        "budget": response.budget.as_ref().map(super::budget_json),
    }))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;
    use scarlett_runtime::pg::cost_routing::RoutingEvidence;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecommendationsDto {
        recommendations: Vec<RecommendationDto>,
        next_cursor: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecommendationDto {
        recommendation_id: String,
        revision: i64,
        status: String,
        task_type: String,
        repo_area: Option<String>,
        current: RouteTargetDto,
        proposed: RouteTargetDto,
        reason_codes: Vec<String>,
        evidence: EvidenceDto,
        created_at: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RouteTargetDto {
        tier: Option<String>,
        model: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct EvidenceDto {
        from: Option<String>,
        to: Option<String>,
        samples: i64,
        escalation_rate: Option<f64>,
        spend: Option<SpendDto>,
        cost_per_outcome_point: Option<CostPerOutcomeDto>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SpendDto {
        micro_usd: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct CostPerOutcomeDto {
        micro_usd: String,
        outcome_points: String,
    }

    fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../scarlett-native/fixtures/cost-recommendations.json"
        ))
        .expect("shared recommendation fixture")
    }

    fn recommendation() -> RoutingRecommendation {
        let expected = fixture();
        let dto: RecommendationsDto =
            serde_json::from_value(expected).expect("native recommendation fixture");
        let row = &dto.recommendations[0];
        RoutingRecommendation {
            recommendation_id: Uuid::parse_str(&row.recommendation_id).expect("recommendation id"),
            revision: row.revision,
            status: row.status.clone(),
            task_type: row.task_type.clone(),
            repo_area: row.repo_area.clone(),
            current: cost_routing::RoutingTarget {
                provider: "current-provider".into(),
                model: row.current.model.clone().unwrap_or_default(),
                tier: row.current.tier.clone(),
            },
            proposed: cost_routing::RoutingTarget {
                provider: "proposed-provider".into(),
                model: row.proposed.model.clone().unwrap_or_default(),
                tier: row.proposed.tier.clone(),
            },
            reason_codes: row.reason_codes.clone(),
            evidence: RoutingEvidence {
                from: row.evidence.from.as_deref().map(|value| value.parse().expect("from")),
                to: row.evidence.to.as_deref().map(|value| value.parse().expect("to")),
                samples: row.evidence.samples,
                escalation_rate: row.evidence.escalation_rate.unwrap_or_default(),
                spend_micro_usd: row
                    .evidence
                    .spend
                    .as_ref()
                    .map(|spend| spend.micro_usd.parse().expect("spend")),
                cost_per_outcome_point: None,
            },
            requested_by: "requester".into(),
            created_at: row.created_at.parse().expect("created at"),
            decided_at: None,
            decided_by: None,
        }
    }

    #[test]
    fn shared_recommendation_response_matches_fixture_and_decodes() {
        let response = json!({
            "recommendations": [recommendation_json(&recommendation()).expect("recommendation")],
            "nextCursor": null,
        });
        assert_eq!(response, fixture());
        let decoded: RecommendationsDto =
            serde_json::from_value(response).expect("native recommendation response fields");
        let row = &decoded.recommendations[0];
        assert_eq!(row.recommendation_id, "ab100000-0000-4000-8000-000000000501");
        assert_eq!(row.current.tier.as_deref(), Some("standard"));
        assert_eq!(row.proposed.model.as_deref(), Some("proposed-model"));
        assert_eq!(row.evidence.from.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(row.evidence.to.as_deref(), Some("2026-01-02T00:00:00Z"));
        assert_eq!(row.evidence.samples, 12);
        assert_eq!(row.evidence.escalation_rate, Some(0.25));
        assert_eq!(
            row.evidence.spend.as_ref().expect("spend").micro_usd,
            "2400"
        );
        assert!(row.evidence.cost_per_outcome_point.is_none());
        assert_eq!(decoded.next_cursor, None);
    }

    #[test]
    fn known_charge_without_outcome_points_has_no_derived_cost() {
        let mut recommendation = recommendation();
        recommendation.evidence.spend_micro_usd = Some(2_400);
        recommendation.evidence.cost_per_outcome_point = Some("2.5".into());
        let response = recommendation_json(&recommendation).expect("recommendation");
        assert_eq!(response["evidence"]["spend"]["microUsd"], "2400");
        assert_eq!(response["evidence"]["costPerOutcomePoint"], Value::Null);
        let decoded: RecommendationDto =
            serde_json::from_value(response).expect("native evidence without outcome points");
        assert_eq!(decoded.evidence.spend.expect("spend").micro_usd, "2400");
        assert!(decoded.evidence.cost_per_outcome_point.is_none());
    }

    #[test]
    fn missing_evidence_stays_null_and_never_becomes_zero() {
        let mut recommendation = recommendation();
        recommendation.evidence.from = None;
        recommendation.evidence.to = None;
        recommendation.evidence.samples = 0;
        recommendation.evidence.spend_micro_usd = None;
        recommendation.evidence.cost_per_outcome_point = Some("2.5".into());
        let response = recommendation_json(&recommendation).expect("recommendation");
        let evidence = &response["evidence"];
        assert_eq!(evidence["from"], Value::Null);
        assert_eq!(evidence["to"], Value::Null);
        assert_eq!(evidence["escalationRate"], Value::Null);
        assert_eq!(evidence["spend"], Value::Null);
        assert_eq!(evidence["costPerOutcomePoint"], Value::Null);
        let decoded: RecommendationDto =
            serde_json::from_value(response).expect("native nullable evidence fields");
        assert_eq!(decoded.evidence.samples, 0);
        assert_eq!(decoded.evidence.escalation_rate, None);
        assert!(decoded.evidence.spend.is_none());
        assert!(decoded.evidence.cost_per_outcome_point.is_none());
    }
}
