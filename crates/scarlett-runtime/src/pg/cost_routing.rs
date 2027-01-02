use jiff::Timestamp;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use sqlx::{
    FromRow, Postgres, Transaction,
    types::chrono::{DateTime, Utc},
};
use uuid::Uuid;

pub use super::cost_control::CostError;
#[path = "routing_review.rs"]
pub mod review;

const MAX_LIMIT: i64 = 100;
const RECOMMENDATION_COLUMNS: &str = "id,owner_id,requested_by,role,from_provider,from_model,\
     to_provider,to_model,reason,samples,escalation_rate,\
     cost_per_outcome_point::text AS cost_per_outcome_point,revision,status,created_at,decided_at,decided_by";
const ROUTING_COLUMNS: &str =
    "org_id,project_id,role,provider,model,recommendation_id,revision,updated_at";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingTarget {
    pub provider: String,
    pub model: String,
    pub tier: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingEvidence {
    pub from: Option<Timestamp>,
    pub to: Option<Timestamp>,
    pub samples: i64,
    pub escalation_rate: f64,
    pub spend_micro_usd: Option<i64>,
    pub cost_per_outcome_point: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingRecommendation {
    pub recommendation_id: Uuid,
    pub revision: i64,
    pub status: String,
    pub task_type: String,
    pub repo_area: Option<String>,
    pub current: RoutingTarget,
    pub proposed: RoutingTarget,
    pub reason_codes: Vec<String>,
    pub evidence: RoutingEvidence,
    pub requested_by: String,
    pub created_at: Timestamp,
    pub decided_at: Option<Timestamp>,
    pub decided_by: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRouting {
    pub role: String,
    pub provider: String,
    pub model: String,
    pub tier: Option<String>,
    pub recommendation_id: Uuid,
    pub revision: i64,
    pub updated_at: Timestamp,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingApproval {
    pub recommendation: RoutingRecommendation,
    pub routing: ProjectRouting,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingDismissal {
    pub recommendation: RoutingRecommendation,
    pub reason: String,
}

#[derive(Clone, Debug)]
pub struct RoutingRecommendationInput {
    pub id: Uuid,
    pub requested_by: String,
    pub role: String,
    pub from_provider: String,
    pub from_model: String,
    pub to_provider: String,
    pub to_model: String,
    pub reason: String,
    pub samples: i64,
    pub escalation_rate: f64,
    pub cost_per_outcome_point: Option<String>,
}

#[derive(FromRow)]
struct RecommendationRow {
    id: Uuid,
    owner_id: String,
    requested_by: String,
    role: String,
    from_provider: String,
    from_model: String,
    to_provider: String,
    to_model: String,
    reason: String,
    samples: i64,
    escalation_rate: f64,
    cost_per_outcome_point: Option<String>,
    revision: i64,
    status: String,
    created_at: DateTime<Utc>,
    decided_at: Option<DateTime<Utc>>,
    decided_by: Option<String>,
}

#[derive(FromRow)]
struct RoutingRow {
    role: String,
    provider: String,
    model: String,
    recommendation_id: Uuid,
    revision: i64,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow)]
struct StoredResponse {
    request_hash: String,
    response: Value,
}

fn valid_text(value: &str, maximum: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= maximum
        && !value.chars().any(char::is_control)
}

fn valid_limit(limit: i64) -> Result<(), CostError> {
    if (1..=MAX_LIMIT).contains(&limit) {
        Ok(())
    } else {
        Err(CostError::InvalidInput)
    }
}

fn valid_optional_number(value: Option<&str>) -> bool {
    value.is_none_or(|value| {
        valid_text(value, 64)
            && value
                .parse::<f64>()
                .is_ok_and(|number| number.is_finite() && number >= 0.0)
    })
}

fn validate_input(input: &RoutingRecommendationInput) -> Result<(), CostError> {
    if input.samples <= 0
        || !input.escalation_rate.is_finite()
        || !(0.0..=1.0).contains(&input.escalation_rate)
        || !valid_text(&input.requested_by, 256)
        || !valid_text(&input.role, 256)
        || !valid_text(&input.from_provider, 256)
        || !valid_text(&input.from_model, 256)
        || !valid_text(&input.to_provider, 256)
        || !valid_text(&input.to_model, 256)
        || !valid_text(&input.reason, 2_000)
        || !valid_optional_number(input.cost_per_outcome_point.as_deref())
    {
        return Err(CostError::InvalidInput);
    }
    Ok(())
}

fn validate_mutation(actor: &str, key: &str, hash: &str) -> Result<(), CostError> {
    if valid_text(actor, 256) && valid_text(key, 256) && valid_text(hash, 256) {
        Ok(())
    } else {
        Err(CostError::InvalidInput)
    }
}

fn from_db(value: DateTime<Utc>) -> Result<Timestamp, CostError> {
    let nanos = i32::try_from(value.timestamp_subsec_nanos()).map_err(|_| CostError::InvalidInput)?;
    Timestamp::new(value.timestamp(), nanos).map_err(|_| CostError::InvalidInput)
}

fn recommendation_dto(row: RecommendationRow) -> Result<RoutingRecommendation, CostError> {
    Ok(RoutingRecommendation {
        recommendation_id: row.id,
        revision: row.revision,
        status: row.status,
        task_type: row.role,
        repo_area: None,
        current: RoutingTarget {
            provider: row.from_provider,
            model: row.from_model,
            tier: None,
        },
        proposed: RoutingTarget {
            provider: row.to_provider,
            model: row.to_model,
            tier: None,
        },
        reason_codes: vec![row.reason],
        evidence: RoutingEvidence {
            from: None,
            to: None,
            samples: row.samples,
            escalation_rate: row.escalation_rate,
            spend_micro_usd: None,
            cost_per_outcome_point: row.cost_per_outcome_point,
        },
        requested_by: row.requested_by,
        created_at: from_db(row.created_at)?,
        decided_at: row.decided_at.map(from_db).transpose()?,
        decided_by: row.decided_by,
    })
}

fn routing_dto(row: RoutingRow) -> Result<ProjectRouting, CostError> {
    Ok(ProjectRouting {
        role: row.role,
        provider: row.provider,
        model: row.model,
        tier: None,
        recommendation_id: row.recommendation_id,
        revision: row.revision,
        updated_at: from_db(row.updated_at)?,
    })
}

async fn ensure_project(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<(), CostError> {
    sqlx::query_scalar::<_, bool>("SELECT true FROM projects WHERE org_id=$1 AND id=$2")
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CostError::NotFound)?;
    Ok(())
}

async fn lock_project(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<String, CostError> {
    sqlx::query_scalar("SELECT created_by FROM projects WHERE org_id=$1 AND id=$2 FOR UPDATE")
        .bind(org_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CostError::NotFound)
}

async fn bump_project(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
) -> Result<(), CostError> {
    sqlx::query(
        "INSERT INTO factory_cost_project_state (org_id,project_id,revision) VALUES ($1,$2,2) \
         ON CONFLICT (org_id,project_id) DO UPDATE SET revision=factory_cost_project_state.revision+1",
    )
    .bind(org_id)
    .bind(project_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn lock_recommendation(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    recommendation_id: Uuid,
) -> Result<RecommendationRow, CostError> {
    let sql = format!(
        "SELECT {RECOMMENDATION_COLUMNS} FROM factory_routing_recommendations \
         WHERE org_id=$1 AND project_id=$2 AND id=$3 FOR UPDATE"
    );
    sqlx::query_as::<_, RecommendationRow>(&sql)
        .bind(org_id)
        .bind(project_id)
        .bind(recommendation_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or(CostError::NotFound)
}

fn authorize_decision(
    row: &RecommendationRow,
    owner: &str,
    actor: &str,
    expected_revision: i64,
) -> Result<(), CostError> {
    if row.owner_id != owner || actor != owner {
        return Err(CostError::NotOwner);
    }
    if actor == row.requested_by {
        return Err(CostError::SelfApproval);
    }
    if row.status != "pending" {
        return Err(CostError::AlreadyDecided);
    }
    if row.revision != expected_revision {
        return Err(CostError::RevisionConflict);
    }
    Ok(())
}

fn json_error(error: serde_json::Error) -> CostError {
    CostError::Database(sqlx::Error::Decode(Box::new(error)))
}

async fn load_response<T: DeserializeOwned>(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    operation: &str,
    key: &str,
    hash: &str,
) -> Result<Option<T>, CostError> {
    let stored = sqlx::query_as::<_, StoredResponse>(
        "SELECT request_hash,response FROM factory_cost_idempotency \
         WHERE org_id=$1 AND project_id=$2 AND operation=$3 AND idempotency_key=$4",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(operation)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    match stored {
        None => Ok(None),
        Some(stored) if stored.request_hash != hash => Err(CostError::IdempotencyConflict),
        Some(stored) => serde_json::from_value(stored.response)
            .map(Some)
            .map_err(json_error),
    }
}

async fn store_response<T: Serialize>(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    operation: &str,
    key: &str,
    hash: &str,
    response: &T,
) -> Result<(), CostError> {
    let response = serde_json::to_value(response).map_err(json_error)?;
    sqlx::query(
        "INSERT INTO factory_cost_idempotency \
         (org_id,project_id,operation,idempotency_key,request_hash,response) \
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(operation)
    .bind(key)
    .bind(hash)
    .bind(response)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn get_recommendation(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    recommendation_id: Uuid,
) -> Result<Option<RoutingRecommendation>, CostError> {
    ensure_project(tx, org_id, project_id).await?;
    let sql = format!(
        "SELECT {RECOMMENDATION_COLUMNS} FROM factory_routing_recommendations \
         WHERE org_id=$1 AND project_id=$2 AND id=$3"
    );
    sqlx::query_as::<_, RecommendationRow>(&sql)
        .bind(org_id)
        .bind(project_id)
        .bind(recommendation_id)
        .fetch_optional(&mut **tx)
        .await?
        .map(recommendation_dto)
        .transpose()
}

pub async fn list_recommendations(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    status: Option<&str>,
    before: Option<Uuid>,
    limit: i64,
) -> Result<(Vec<RoutingRecommendation>, Option<Uuid>), CostError> {
    valid_limit(limit)?;
    if status.is_some_and(|status| !matches!(status, "pending" | "applied" | "dismissed")) {
        return Err(CostError::InvalidInput);
    }
    ensure_project(tx, org_id, project_id).await?;
    if let Some(before) = before {
        let cursor: Option<bool> = sqlx::query_scalar(
            "SELECT true FROM factory_routing_recommendations \
             WHERE org_id=$1 AND project_id=$2 AND id=$3 \
               AND ($4::text IS NULL OR status=$4)",
        )
        .bind(org_id)
        .bind(project_id)
        .bind(before)
        .bind(status)
        .fetch_optional(&mut **tx)
        .await?;
        if cursor.is_none() {
            return Err(CostError::InvalidInput);
        }
    }
    let sql = format!(
        "SELECT {RECOMMENDATION_COLUMNS} FROM factory_routing_recommendations \
         WHERE org_id=$1 AND project_id=$2 AND ($3::text IS NULL OR status=$3) \
           AND ($5::uuid IS NULL OR (created_at,id) < \
             (SELECT created_at,id FROM factory_routing_recommendations WHERE id=$5)) \
         ORDER BY created_at DESC,id DESC LIMIT $4"
    );
    let rows = sqlx::query_as::<_, RecommendationRow>(&sql)
        .bind(org_id)
        .bind(project_id)
        .bind(status)
        .bind(limit.saturating_add(1))
        .bind(before)
        .fetch_all(&mut **tx)
        .await?;
    let more = rows.len() > limit as usize;
    let mut recommendations = rows
        .into_iter()
        .map(recommendation_dto)
        .collect::<Result<Vec<_>, _>>()?;
    recommendations.truncate(limit as usize);
    let next = more.then(|| recommendations.last().map(|row| row.recommendation_id)).flatten();
    Ok((recommendations, next))
}

pub async fn project_routing_for_role(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    role: &str,
) -> Result<Option<ProjectRouting>, CostError> {
    let sql = format!(
        "SELECT {ROUTING_COLUMNS} FROM factory_project_routing \
         WHERE org_id=$1 AND project_id=$2 AND role=$3"
    );
    sqlx::query_as::<_, RoutingRow>(&sql)
        .bind(org_id)
        .bind(project_id)
        .bind(role)
        .fetch_optional(&mut **tx)
        .await?
        .map(routing_dto)
        .transpose()
}

pub async fn list_project_routing(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    limit: i64,
) -> Result<Vec<ProjectRouting>, CostError> {
    valid_limit(limit)?;
    ensure_project(tx, org_id, project_id).await?;
    let sql = format!(
        "SELECT {ROUTING_COLUMNS} FROM factory_project_routing \
         WHERE org_id=$1 AND project_id=$2 ORDER BY role LIMIT $3"
    );
    let rows = sqlx::query_as::<_, RoutingRow>(&sql)
        .bind(org_id)
        .bind(project_id)
        .bind(limit)
        .fetch_all(&mut **tx)
        .await?;
    rows.into_iter().map(routing_dto).collect()
}

pub async fn create_recommendation(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    input: &RoutingRecommendationInput,
) -> Result<RoutingRecommendation, CostError> {
    validate_input(input)?;
    let owner = lock_project(tx, org_id, project_id).await?;
    let sql = format!(
        "INSERT INTO factory_routing_recommendations \
         (id,org_id,project_id,owner_id,requested_by,role,from_provider,from_model,\
          to_provider,to_model,reason,samples,escalation_rate,cost_per_outcome_point) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14::numeric) \
         RETURNING {RECOMMENDATION_COLUMNS}"
    );
    let row = sqlx::query_as::<_, RecommendationRow>(&sql)
        .bind(input.id)
        .bind(org_id)
        .bind(project_id)
        .bind(owner)
        .bind(&input.requested_by)
        .bind(&input.role)
        .bind(&input.from_provider)
        .bind(&input.from_model)
        .bind(&input.to_provider)
        .bind(&input.to_model)
        .bind(&input.reason)
        .bind(input.samples)
        .bind(input.escalation_rate)
        .bind(input.cost_per_outcome_point.as_deref())
        .fetch_one(&mut **tx)
        .await?;
    recommendation_dto(row)
}

pub async fn approve_recommendation(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    recommendation_id: Uuid,
    actor: &str,
    expected_revision: i64,
    proposed_provider: &str,
    proposed_model: &str,
    eligible: bool,
    idempotency_key: &str,
    request_hash: &str,
) -> Result<RoutingApproval, CostError> {
    validate_mutation(actor, idempotency_key, request_hash)?;
    if !valid_text(proposed_provider, 256) || !valid_text(proposed_model, 256) {
        return Err(CostError::InvalidInput);
    }
    let operation = "routing.approve";
    let owner = lock_project(tx, org_id, project_id).await?;
    if let Some(saved) = load_response(tx, org_id, project_id, operation, idempotency_key, request_hash).await? {
        return Ok(saved);
    }
    let row = lock_recommendation(tx, org_id, project_id, recommendation_id).await?;
    authorize_decision(&row, &owner, actor, expected_revision)?;
    if row.to_provider != proposed_provider || row.to_model != proposed_model {
        return Err(CostError::InvalidInput);
    }
    if !eligible {
        return Err(CostError::IneligibleModel);
    }
    let sql = format!(
        "UPDATE factory_routing_recommendations SET status='applied',revision=revision+1,\
         decided_at=clock_timestamp(),decided_by=$4 \
         WHERE org_id=$1 AND project_id=$2 AND id=$3 RETURNING {RECOMMENDATION_COLUMNS}"
    );
    let recommendation = sqlx::query_as::<_, RecommendationRow>(&sql)
        .bind(org_id)
        .bind(project_id)
        .bind(recommendation_id)
        .bind(actor)
        .fetch_one(&mut **tx)
        .await?;
    let routing_sql = format!(
        "INSERT INTO factory_project_routing \
         (org_id,project_id,role,provider,model,recommendation_id) VALUES ($1,$2,$3,$4,$5,$6) \
         ON CONFLICT (org_id,project_id,role) DO UPDATE SET provider=EXCLUDED.provider,\
         model=EXCLUDED.model,recommendation_id=EXCLUDED.recommendation_id,\
         revision=factory_project_routing.revision+1,updated_at=clock_timestamp() \
         RETURNING {ROUTING_COLUMNS}"
    );
    let routing = sqlx::query_as::<_, RoutingRow>(&routing_sql)
        .bind(org_id)
        .bind(project_id)
        .bind(&row.role)
        .bind(proposed_provider)
        .bind(proposed_model)
        .bind(recommendation_id)
        .fetch_one(&mut **tx)
        .await?;
    bump_project(tx, org_id, project_id).await?;
    let response = RoutingApproval {
        recommendation: recommendation_dto(recommendation)?,
        routing: routing_dto(routing)?,
    };
    store_response(tx, org_id, project_id, operation, idempotency_key, request_hash, &response).await?;
    Ok(response)
}

pub async fn dismiss_recommendation(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
    project_id: Uuid,
    recommendation_id: Uuid,
    actor: &str,
    expected_revision: i64,
    reason: &str,
    idempotency_key: &str,
    request_hash: &str,
) -> Result<RoutingDismissal, CostError> {
    validate_mutation(actor, idempotency_key, request_hash)?;
    if !valid_text(reason, 2_000) {
        return Err(CostError::InvalidInput);
    }
    let operation = "routing.dismiss";
    let owner = lock_project(tx, org_id, project_id).await?;
    if let Some(saved) = load_response(tx, org_id, project_id, operation, idempotency_key, request_hash).await? {
        return Ok(saved);
    }
    let row = lock_recommendation(tx, org_id, project_id, recommendation_id).await?;
    authorize_decision(&row, &owner, actor, expected_revision)?;
    let sql = format!(
        "UPDATE factory_routing_recommendations SET status='dismissed',revision=revision+1,\
         decided_at=clock_timestamp(),decided_by=$4 \
         WHERE org_id=$1 AND project_id=$2 AND id=$3 RETURNING {RECOMMENDATION_COLUMNS}"
    );
    let recommendation = sqlx::query_as::<_, RecommendationRow>(&sql)
        .bind(org_id)
        .bind(project_id)
        .bind(recommendation_id)
        .bind(actor)
        .fetch_one(&mut **tx)
        .await?;
    bump_project(tx, org_id, project_id).await?;
    let response = RoutingDismissal {
        recommendation: recommendation_dto(recommendation)?,
        reason: reason.to_owned(),
    };
    store_response(tx, org_id, project_id, operation, idempotency_key, request_hash, &response).await?;
    Ok(response)
}
