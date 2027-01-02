#![forbid(unsafe_code)]

use std::sync::Arc;

use axum::{
    Extension,
    body::to_bytes,
    extract::{Path, Request, rejection::PathRejection},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use jiff::Timestamp;
use scarlett_runtime::pg::cost_control::{self, BudgetInput, CostBudget, CostError};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{ProjectReads, contract, native_json};

#[path = "cost-routing-routes.rs"]
pub(super) mod routing;
#[path = "lane-capacity-routes.rs"]
mod lane_capacity;
#[path = "budget-center.rs"]
mod center;
pub(in crate::units) use center::budget_center;
#[path = "scheduler.rs"]
mod scheduler;
pub(in crate::units) use scheduler::project_fleet;
#[path = "routing-review.rs"]
mod review;
pub(in crate::units) use review::routing_review;
pub(in crate::units) use lane_capacity::{capacity_grant, capacity_holds, planning_defer, planning_resume};

pub(crate) use routing::{
    approve_approval, approve_recommendation, approvals, dismiss_approval,
    dismiss_recommendation, project_routing, recommendations,
};

const BODY_LIMIT: usize = 16 * 1024;
const QUERY_LIMIT: usize = 2_048;
const DEFAULT_PAGE: i64 = 25;
const MAX_PAGE: i64 = 100;

#[derive(Debug)]
pub(super) struct Scope {
    pub(super) org: String,
    pub(super) project: Uuid,
    pub(super) actor: String,
}

#[derive(Debug, Clone)]
pub(super) struct Failure {
    status: StatusCode,
    code: &'static str,
    message: &'static str,
}

impl Failure {
    const fn new(status: StatusCode, code: &'static str, message: &'static str) -> Self {
        Self { status, code, message }
    }

    fn respond(self, headers: &HeaderMap) -> Response {
        native_json(
            self.status,
            json!({"error": self.code, "message": self.message}),
            headers,
        )
    }
}

pub(super) type RouteResult<T> = Result<T, Failure>;

pub(super) fn invalid_query() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST, "invalid_query", "Invalid query parameters.")
}

fn invalid_budget() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST, "invalid_budget", "Invalid budget input.")
}

pub(super) fn invalid_revision() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST, "invalid_revision", "Invalid expected revision.")
}

fn invalid_json() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST, "invalid_json", "Invalid JSON body.")
}

pub(super) fn database() -> Failure {
    Failure::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "cost_data_unavailable",
        "Authoritative cost data is unavailable.",
    )
}

pub(super) fn project_not_found() -> Failure {
    Failure::new(StatusCode::NOT_FOUND, "project_not_found", "Project not found.")
}

pub(super) fn missing(kind: &'static str) -> Failure {
    Failure::new(StatusCode::NOT_FOUND, kind, "Requested cost resource was not found.")
}

pub(super) fn model_not_eligible() -> Failure {
    Failure::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        "model_not_eligible",
        "Model is not eligible for this project and capability.",
    )
}

pub(super) fn model_catalog_error(status: StatusCode) -> Failure {
    if status == StatusCode::NOT_FOUND {
        project_not_found()
    } else {
        Failure::new(
            status,
            "model_catalog_unavailable",
            "Model catalog is unavailable.",
        )
    }
}

pub(super) fn iso(value: Timestamp) -> String {
    value.to_string()
}

fn decimal(value: i64) -> Value {
    Value::String(value.to_string())
}

fn optional_decimal(value: Option<i64>) -> Value {
    value.map_or(Value::Null, decimal)
}

pub(super) fn budget_json(budget: &CostBudget) -> Value {
    json!({
        "budgetId": budget.id,
        "goalId": budget.goal_id,
        "tier": budget.tier,
        "unit": budget.unit,
        "period": budget.period,
        "limit": decimal(budget.limit_amount),
        "spent": optional_decimal(budget.spent),
        "reserved": decimal(budget.reserved),
        "remaining": optional_decimal(budget.remaining),
        "state": budget.state,
        "updatedAt": iso(budget.updated_at),
    })
}

fn authorization_error(error: contract::ApiError) -> Failure {
    let status = error.status();
    let (code, message) = match status {
        StatusCode::UNAUTHORIZED => ("unauthorized", "Authentication required."),
        StatusCode::FORBIDDEN => ("forbidden", "Owner authorization is required."),
        StatusCode::NOT_FOUND => return project_not_found(),
        _ => ("invalid_query", "Project authorization is invalid."),
    };
    Failure::new(status, code, message)
}

pub(super) fn authorize<'a>(
    storage: &'a ProjectReads,
    request: &Request,
    project: Uuid,
) -> impl Future<Output = RouteResult<Scope>> + Send + use<'a> {
    let authorized = contract::authorize_request(&storage.pool, request);
    async move {
        let (principal, scope) = authorized.await.map_err(authorization_error)?;
        principal.require_user().map_err(authorization_error)?;
        if scope.project_id() != project || scope.org_id() != principal.org_id() {
            return Err(project_not_found());
        }
        Ok(Scope {
            org: scope.org_id().to_owned(),
            project,
            actor: principal.user_id().to_owned(),
        })
    }
}

fn canonical_uuid(value: &str, failure: Failure) -> RouteResult<Uuid> {
    let parsed = Uuid::parse_str(value).map_err(|_| failure.clone())?;
    if value != parsed.hyphenated().to_string() {
        return Err(failure);
    }
    Ok(parsed)
}

pub(super) fn project_path(path: Result<Path<String>, PathRejection>) -> RouteResult<Uuid> {
    let Path(project) = path.map_err(|_| project_not_found())?;
    canonical_uuid(&project, project_not_found())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct BudgetPath {
    id: String,
    budget_id: String,
}

fn budget_path(path: Result<Path<BudgetPath>, PathRejection>) -> RouteResult<(Uuid, Uuid)> {
    let Path(path) = path.map_err(|_| project_not_found())?;
    let project = canonical_uuid(&path.id, project_not_found())?;
    let budget = canonical_uuid(&path.budget_id, missing("budget_not_found"))?;
    Ok((project, budget))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RecommendationPath {
    id: String,
    recommendation_id: String,
}

pub(super) fn recommendation_path(
    path: Result<Path<RecommendationPath>, PathRejection>,
) -> RouteResult<(Uuid, Uuid)> {
    let Path(path) = path.map_err(|_| project_not_found())?;
    let project = canonical_uuid(&path.id, project_not_found())?;
    let recommendation = canonical_uuid(
        &path.recommendation_id,
        missing("recommendation_not_found"),
    )?;
    Ok((project, recommendation))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApprovalPath {
    id: String,
    approval_id: String,
}

pub(super) fn approval_path(
    path: Result<Path<ApprovalPath>, PathRejection>,
) -> RouteResult<(Uuid, Uuid)> {
    let Path(path) = path.map_err(|_| project_not_found())?;
    let project = canonical_uuid(&path.id, project_not_found())?;
    let approval = canonical_uuid(&path.approval_id, missing("approval_not_found"))?;
    Ok((project, approval))
}

pub(super) fn method_not_allowed(headers: &HeaderMap, allow: &'static str) -> Response {
    let mut response = Failure::new(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "Method not allowed.",
    )
    .respond(headers);
    if let Ok(value) = axum::http::HeaderValue::from_str(allow) {
        response
            .headers_mut()
            .insert(axum::http::header::ALLOW, value);
    }
    response
}

fn budget_envelope_json(
    project: Uuid,
    revision: i64,
    budgets: &[CostBudget],
    at: Timestamp,
) -> Value {
    json!({
        "projectId": project,
        "revision": revision,
        "budgets": budgets.iter().map(budget_json).collect::<Vec<_>>(),
        "asOf": iso(at),
    })
}

pub(super) async fn envelope(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    at: Timestamp,
) -> Result<Value, CostError> {
    let revision = cost_control::project_revision(tx, &scope.org, scope.project).await?;
    let budgets = cost_control::list_budgets(tx, &scope.org, scope.project, at).await?;
    Ok(budget_envelope_json(scope.project, revision, &budgets, at))
}

pub(crate) async fn budgets(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::GET {
        return method_not_allowed(request.headers(), "GET, POST");
    }
    let headers = request.headers().clone();
    let result = async move {
        let project = project_path(path)?;
        let scope = authorize(&storage, &request, project).await?;
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        let body = envelope(&mut tx, &scope, Timestamp::now())
            .await
            .map_err(map_cost_error)?;
        tx.commit().await.map_err(|_| database())?;
        Ok(body)
    }
    .await;
    mutation_response(result, &headers)
}

pub(super) fn map_cost_error(error: CostError) -> Failure {
    match error {
        CostError::NotFound => missing("budget_not_found"),
        CostError::RevisionConflict => Failure::new(
            StatusCode::CONFLICT,
            "revision_conflict",
            "Refetch before retrying.",
        ),
        CostError::IdempotencyConflict => Failure::new(
            StatusCode::CONFLICT,
            "idempotency_conflict",
            "Idempotency key was used for a different request.",
        ),
        CostError::NotOwner | CostError::SelfApproval => Failure::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Owner authorization is required and agents cannot approve their own request.",
        ),
        CostError::AlreadyDecided => Failure::new(
            StatusCode::CONFLICT,
            "already_decided",
            "Request has already been decided.",
        ),
        CostError::Expired => Failure::new(
            StatusCode::CONFLICT,
            "expired",
            "Request has expired.",
        ),
        CostError::EnforcementUnavailable => Failure::new(
            StatusCode::CONFLICT,
            "limit_enforcement_unavailable",
            "Budget scope cannot be enforced.",
        ),
        CostError::IneligibleModel => model_not_eligible(),
        CostError::LimitExceeded => Failure::new(
            StatusCode::CONFLICT,
            "budget_limit_exceeded",
            "Budget limit exceeded; owner approval or a budget change is required.",
        ),
        CostError::InvalidInput => invalid_budget(),
        CostError::Database(_) => database(),
    }
}

pub(super) fn map_routing_error(error: CostError) -> Failure {
    match error {
        CostError::NotFound => missing("recommendation_not_found"),
        CostError::InvalidInput => invalid_query(),
        other => map_cost_error(other),
    }
}

pub(super) fn map_approval_error(error: CostError) -> Failure {
    match error {
        CostError::NotFound => missing("approval_not_found"),
        CostError::InvalidInput => invalid_revision(),
        other => map_cost_error(other),
    }
}

pub(super) async fn body(
    request: Request,
) -> RouteResult<(HeaderMap, Vec<u8>, Map<String, Value>)> {
    let (parts, incoming) = request.into_parts();
    let bytes = to_bytes(incoming, BODY_LIMIT)
        .await
        .map_err(|_| {
            Failure::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "invalid_json",
                "Request body is too large or invalid.",
            )
        })?
        .to_vec();
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| invalid_json())?;
    let object = value.as_object().cloned().ok_or_else(invalid_json)?;
    Ok((parts.headers, bytes, object))
}

pub(super) fn idempotency_key(headers: &HeaderMap) -> RouteResult<String> {
    let mut values = headers.get_all("idempotency-key").iter();
    let value = values.next().ok_or_else(|| {
        Failure::new(
            StatusCode::BAD_REQUEST,
            "invalid_idempotency_key",
            "Idempotency-Key is required.",
        )
    })?;
    if values.next().is_some() {
        return Err(Failure::new(
            StatusCode::BAD_REQUEST,
            "invalid_idempotency_key",
            "Exactly one Idempotency-Key is required.",
        ));
    }
    let key = std::str::from_utf8(value.as_bytes())
        .ok()
        .map(str::trim)
        .filter(|key| (1..=256).contains(&key.len()) && !key.chars().any(char::is_control))
        .ok_or_else(|| {
            Failure::new(
                StatusCode::BAD_REQUEST,
                "invalid_idempotency_key",
                "Idempotency-Key must contain 1 to 256 characters.",
            )
        })?;
    Ok(key.to_owned())
}

pub(super) fn request_hash(method: &Method, path: &str, bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(method.as_str().as_bytes());
    hash.update([0]);
    hash.update(path.as_bytes());
    hash.update([0]);
    hash.update(bytes);
    format!("{:x}", hash.finalize())
}

pub(super) fn string<'a>(
    input: &'a Map<String, Value>,
    name: &str,
    maximum: usize,
) -> RouteResult<&'a str> {
    input
        .get(name)
        .and_then(Value::as_str)
        .filter(|value| {
            !value.trim().is_empty()
                && value.len() <= maximum
                && !value.chars().any(char::is_control)
        })
        .ok_or_else(invalid_budget)
}

fn amount(input: &Map<String, Value>, name: &str) -> RouteResult<i64> {
    let value = input
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(invalid_budget)?;
    if value.is_empty()
        || value.len() > 19
        || value.starts_with('0') && value.len() > 1
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid_budget());
    }
    value
        .parse::<i64>()
        .ok()
        .filter(|amount| *amount > 0)
        .ok_or_else(invalid_budget)
}

pub(super) fn revision(input: &Map<String, Value>) -> RouteResult<i64> {
    input
        .get("expectedRevision")
        .and_then(Value::as_u64)
        .and_then(|revision| i64::try_from(revision).ok())
        .filter(|revision| *revision > 0)
        .ok_or_else(invalid_revision)
}

#[derive(sqlx::FromRow)]
struct StoredResponse {
    request_hash: String,
    response: Value,
}

pub(super) async fn replay(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    operation: &str,
    key: &str,
    hash: &str,
) -> Result<Option<Value>, CostError> {
    let stored = sqlx::query_as::<_, StoredResponse>(
        "SELECT request_hash,response FROM factory_cost_idempotency \
         WHERE org_id=$1 AND project_id=$2 AND operation=$3 AND idempotency_key=$4",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .bind(operation)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    match stored {
        None => Ok(None),
        Some(stored) if stored.request_hash != hash => Err(CostError::IdempotencyConflict),
        Some(stored) => Ok(Some(stored.response)),
    }
}

async fn save_response(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    operation: &str,
    key: &str,
    hash: &str,
    response: &Value,
) -> Result<(), CostError> {
    sqlx::query(
        "INSERT INTO factory_cost_idempotency \
         (org_id,project_id,operation,idempotency_key,request_hash,response) \
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .bind(operation)
    .bind(key)
    .bind(hash)
    .bind(response)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn lock_owned_project(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
) -> Result<(), CostError> {
    let owner = sqlx::query_scalar::<_, String>(
        "SELECT created_by FROM projects WHERE org_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(CostError::NotFound)?;
    if owner != scope.actor {
        return Err(CostError::NotOwner);
    }
    sqlx::query(
        "INSERT INTO factory_cost_project_state (org_id,project_id) VALUES ($1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .execute(&mut **tx)
    .await?;
    sqlx::query_scalar::<_, i64>(
        "SELECT revision FROM factory_cost_project_state \
         WHERE org_id=$1 AND project_id=$2 FOR UPDATE",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .fetch_one(&mut **tx)
    .await?;
    Ok(())
}

fn optional_goal(input: &Map<String, Value>) -> RouteResult<Option<String>> {
    match input.get("goalId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(goal))
            if !goal.trim().is_empty()
                && goal.len() <= 256
                && !goal.chars().any(char::is_control) =>
        {
            Ok(Some(goal.clone()))
        }
        _ => Err(invalid_budget()),
    }
}

fn create_input(input: &Map<String, Value>, actor: &str) -> RouteResult<BudgetInput> {
    Ok(BudgetInput {
        id: Uuid::new_v4(),
        owner_id: actor.to_owned(),
        goal_id: optional_goal(input)?,
        tier: string(input, "tier", 16)?.to_owned(),
        unit: string(input, "unit", 32)?.to_owned(),
        period: string(input, "period", 16)?.to_owned(),
        limit_amount: amount(input, "limit")?,
    })
}

#[derive(Clone, Copy)]
enum BudgetMutation {
    Create,
    Update(Uuid),
    Delete(Uuid),
}

pub(crate) async fn create_budget(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::POST {
        return method_not_allowed(request.headers(), "GET, POST");
    }
    let headers = request.headers().clone();
    let result = project_path(path).map(|project| (project, BudgetMutation::Create));
    budget_mutation(storage, request, headers, result).await
}

pub(crate) async fn update_budget(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BudgetPath>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::PUT {
        return method_not_allowed(request.headers(), "PUT, DELETE");
    }
    let headers = request.headers().clone();
    let result = budget_path(path).map(|(project, budget)| (project, BudgetMutation::Update(budget)));
    budget_mutation(storage, request, headers, result).await
}

pub(crate) async fn delete_budget(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<BudgetPath>, PathRejection>,
    request: Request,
) -> Response {
    if request.method() != Method::DELETE {
        return method_not_allowed(request.headers(), "PUT, DELETE");
    }
    let headers = request.headers().clone();
    let result = budget_path(path).map(|(project, budget)| (project, BudgetMutation::Delete(budget)));
    budget_mutation(storage, request, headers, result).await
}

async fn budget_mutation(
    storage: ProjectReads,
    request: Request,
    headers: HeaderMap,
    path: RouteResult<(Uuid, BudgetMutation)>,
) -> Response {
    let result = async {
        let (project, mutation) = path?;
        let scope = authorize(&storage, &request, project).await?;
        let method = request.method().clone();
        let uri_path = request.uri().path().to_owned();
        let (headers, bytes, input) = body(request).await?;
        let key = idempotency_key(&headers)?;
        let hash = request_hash(&method, &uri_path, &bytes);
        let at = Timestamp::now();
        let mut tx = storage.pool.begin().await.map_err(|_| database())?;
        lock_owned_project(&mut tx, &scope)
            .await
            .map_err(map_cost_error)?;
        let operation = match mutation {
            BudgetMutation::Create => "budget.create".to_owned(),
            BudgetMutation::Update(id) => format!("budget.update:{id}"),
            BudgetMutation::Delete(id) => format!("budget.delete:{id}"),
        };
        if let Some(saved) = replay(&mut tx, &scope, &operation, &key, &hash)
            .await
            .map_err(map_cost_error)?
        {
            tx.commit().await.map_err(|_| database())?;
            return Ok(saved);
        }
        match mutation {
            BudgetMutation::Create => {
                let input = create_input(&input, &scope.actor)?;
                cost_control::create_budget(&mut tx, &scope.org, scope.project, &input, at)
                    .await
                    .map_err(map_cost_error)?;
            }
            BudgetMutation::Update(budget) => {
                cost_control::update_budget(
                    &mut tx,
                    &scope.org,
                    scope.project,
                    budget,
                    &scope.actor,
                    revision(&input)?,
                    amount(&input, "limit")?,
                    at,
                )
                .await
                .map_err(map_cost_error)?;
            }
            BudgetMutation::Delete(budget) => {
                delete_budget_in(&mut tx, &scope, budget, revision(&input)?).await?;
            }
        }
        let response = envelope(&mut tx, &scope, at)
            .await
            .map_err(map_cost_error)?;
        save_response(&mut tx, &scope, &operation, &key, &hash, &response)
            .await
            .map_err(map_cost_error)?;
        tx.commit().await.map_err(|_| database())?;
        Ok(response)
    }
    .await;
    mutation_response(result, &headers)
}

async fn delete_budget_in(
    tx: &mut Transaction<'_, Postgres>,
    scope: &Scope,
    budget_id: Uuid,
    expected: i64,
) -> RouteResult<()> {
    let current = cost_control::project_revision(tx, &scope.org, scope.project)
        .await
        .map_err(map_cost_error)?;
    if current != expected {
        return Err(map_cost_error(CostError::RevisionConflict));
    }
    let owner = sqlx::query_scalar::<_, String>(
        "SELECT owner_id FROM factory_cost_budgets \
         WHERE org_id=$1 AND project_id=$2 AND id=$3 FOR UPDATE",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .bind(budget_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| database())?
    .ok_or_else(|| missing("budget_not_found"))?;
    if owner != scope.actor {
        return Err(map_cost_error(CostError::NotOwner));
    }
    let usage = sqlx::query_scalar::<_, i64>(
        "SELECT (SELECT count(*)::bigint FROM factory_cost_calls WHERE budget_id=$1) + \
         (SELECT count(*)::bigint FROM factory_cost_attempt_grants WHERE budget_id=$1) + \
         (SELECT count(*)::bigint FROM factory_cost_approvals WHERE budget_id=$1)",
    )
    .bind(budget_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| database())?;
    if usage != 0 {
        return Err(map_cost_error(CostError::EnforcementUnavailable));
    }
    sqlx::query("DELETE FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 AND id=$3")
        .bind(&scope.org)
        .bind(scope.project)
        .bind(budget_id)
        .execute(&mut **tx)
        .await
        .map_err(|_| database())?;
    sqlx::query(
        "UPDATE factory_cost_project_state SET revision=revision+1 \
         WHERE org_id=$1 AND project_id=$2",
    )
    .bind(&scope.org)
    .bind(scope.project)
    .execute(&mut **tx)
    .await
    .map_err(|_| database())?;
    Ok(())
}

pub(super) fn mutation_response(result: RouteResult<Value>, headers: &HeaderMap) -> Response {
    match result {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(failure) => failure.respond(headers),
    }
}

pub(super) fn query_values(
    request: &Request,
    allowed: &[&str],
) -> RouteResult<Map<String, Value>> {
    let query = request.uri().query().unwrap_or_default();
    if query.len() > QUERY_LIMIT {
        return Err(invalid_query());
    }
    let mut values = Map::new();
    for (name, value) in form_urlencoded::parse(query.as_bytes()) {
        if !allowed.contains(&name.as_ref()) || values.contains_key(name.as_ref()) {
            return Err(invalid_query());
        }
        values.insert(name.into_owned(), Value::String(value.into_owned()));
    }
    Ok(values)
}

pub(super) fn page(
    request: &Request,
    statuses: &[&str],
) -> RouteResult<(Option<String>, Option<Uuid>, i64)> {
    let values = query_values(request, &["status", "before", "limit"])?;
    let status = values
        .get("status")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if status
        .as_deref()
        .is_some_and(|status| !statuses.contains(&status))
    {
        return Err(invalid_query());
    }
    let before = values
        .get("before")
        .and_then(Value::as_str)
        .map(|value| canonical_uuid(value, invalid_query()))
        .transpose()?;
    let limit = match values.get("limit").and_then(Value::as_str) {
        None => DEFAULT_PAGE,
        Some(value)
            if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            value.parse::<i64>().map_err(|_| invalid_query())?
        }
        Some(_) => return Err(invalid_query()),
    };
    if !(1..=MAX_PAGE).contains(&limit) {
        return Err(invalid_query());
    }
    Ok((status, before, limit))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BudgetEnvelopeDto {
        project_id: Uuid,
        revision: i64,
        budgets: Vec<BudgetDto>,
        as_of: String,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BudgetDto {
        budget_id: Uuid,
        goal_id: Option<String>,
        tier: String,
        unit: String,
        period: String,
        limit: String,
        spent: Option<String>,
        reserved: Option<String>,
        remaining: Option<String>,
        state: String,
        updated_at: String,
    }

    fn fixture() -> Value {
        serde_json::from_str(include_str!(
            "../../../../scarlett-native/fixtures/cost-budgets.json"
        ))
        .expect("shared budget fixture")
    }

    fn timestamp() -> Timestamp {
        "2026-01-01T00:00:00Z".parse().expect("budget timestamp")
    }

    fn budgets() -> Vec<CostBudget> {
        vec![
            CostBudget {
                id: Uuid::parse_str("ab100000-0000-4000-8000-000000000301").expect("budget id"),
                goal_id: Some("ab100000-0000-4000-8000-000000000401".into()),
                tier: "standard".into(),
                unit: "microUsd".into(),
                period: "daily".into(),
                period_from: timestamp(),
                period_to: timestamp(),
                limit_amount: 10_000,
                spent: Some(2_500),
                reserved: 500,
                remaining: Some(7_000),
                state: "ok".into(),
                revision: 1,
                updated_at: timestamp(),
            },
            CostBudget {
                id: Uuid::parse_str("ab100000-0000-4000-8000-000000000302").expect("budget id"),
                goal_id: None,
                tier: "standard".into(),
                unit: "calls".into(),
                period: "monthly".into(),
                period_from: timestamp(),
                period_to: timestamp(),
                limit_amount: 100,
                spent: None,
                reserved: 0,
                remaining: None,
                state: "unknown".into(),
                revision: 1,
                updated_at: timestamp(),
            },
        ]
    }

    #[test]
    fn shared_budget_response_matches_native_fixture_and_decodes() {
        let project = Uuid::parse_str("ab100000-0000-4000-8000-000000000001").expect("project id");
        let at = "2026-01-02T00:00:00Z".parse().expect("as of");
        let response = budget_envelope_json(project, 3, &budgets(), at);
        assert_eq!(response, fixture());
        let decoded: BudgetEnvelopeDto =
            serde_json::from_value(response).expect("native budget response fields");
        assert_eq!(decoded.project_id, project);
        assert_eq!(decoded.revision, 3);
        assert_eq!(decoded.as_of, "2026-01-02T00:00:00Z");
        assert_eq!(decoded.budgets.len(), 2);
        assert_eq!(decoded.budgets[0].limit, "10000");
        assert_eq!(decoded.budgets[0].spent.as_deref(), Some("2500"));
        assert_eq!(decoded.budgets[0].remaining.as_deref(), Some("7000"));
        assert_eq!(decoded.budgets[1].goal_id, None);
        assert_eq!(decoded.budgets[1].spent, None);
        assert_eq!(decoded.budgets[1].reserved.as_deref(), Some("0"));
        assert_eq!(decoded.budgets[1].remaining, None);
        assert_eq!(decoded.budgets[1].state, "unknown");
    }
}
