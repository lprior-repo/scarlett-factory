use super::{idempotency::*, item_schemas::ItemSchemas, *};
use sqlx::{Postgres, Transaction};

const SINGLE_ERROR: &str = "Error adding item to dataset";
const BATCH_ERROR: &str = "Error batch inserting items";

#[derive(Debug)]
enum WriteFailure {
    Database(sqlx::Error),
    MissingDataset,
    Plan(PlanFailure),
    Schema(String),
    Limit,
    InconsistentPlan,
    Allocation(std::collections::TryReserveError),
}

impl From<sqlx::Error> for WriteFailure {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error)
    }
}

impl From<PlanFailure> for WriteFailure {
    fn from(error: PlanFailure) -> Self {
        Self::Plan(error)
    }
}

impl WriteFailure {
    fn response(self, message: &str, headers: &HeaderMap) -> Response {
        match self {
            Self::MissingDataset => native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                headers,
            ),
            Self::Plan(PlanFailure::Corrupt(external_id)) => {
                corrupt_history_response(&external_id, headers)
            }
            Self::Plan(PlanFailure::Conflicts(conflicts)) => {
                tracing::debug!(
                    conflict_count = conflicts.len(),
                    "Dataset item identities conflict"
                );
                identity_conflict_response(headers)
            }
            Self::Schema(message) => {
                native_json(StatusCode::BAD_REQUEST, json!({"error":message}), headers)
            }
            Self::Limit | Self::Plan(PlanFailure::ProjectionLimit) => native_json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"error":"Dataset item response exceeds the byte limit"}),
                headers,
            ),
            Self::Database(_) | Self::InconsistentPlan | Self::Allocation(_) => {
                match &self {
                    Self::Database(error) => tracing::debug!(%error, "Dataset item write failed"),
                    Self::Allocation(error) => {
                        tracing::debug!(%error, "Dataset item response allocation failed")
                    }
                    _ => {}
                }
                native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":message}),
                    headers,
                )
            }
        }
    }
}

struct DatasetOwner {
    organization_id: Option<String>,
    project_id: Option<String>,
}

impl DatasetOwner {
    fn as_ref(&self) -> (Option<&str>, Option<&str>) {
        (self.organization_id.as_deref(), self.project_id.as_deref())
    }
}

async fn lock_owner(
    tx: &mut Transaction<'_, Postgres>,
    dataset_id: &str,
    scope: &StoredScope,
) -> Result<DatasetOwner, WriteFailure> {
    let (organization_id, project_id) = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        r#"SELECT "organizationId","projectId" FROM scarlett_datasets
           WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3 FOR UPDATE"#,
    )
    .bind(dataset_id)
    .bind(&scope.org_id())
    .bind(&scope.project_key())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or(WriteFailure::MissingDataset)?;
    Ok(DatasetOwner {
        organization_id,
        project_id,
    })
}

async fn bump_version(tx: &mut Transaction<'_, Postgres>, dataset_id: &str) -> sqlx::Result<i32> {
    sqlx::query_scalar(r#"UPDATE scarlett_datasets SET version=version+1,"updatedAt"=now() WHERE id=$1 RETURNING version"#)
        .bind(dataset_id).fetch_one(&mut **tx).await
}

async fn record_version(
    tx: &mut Transaction<'_, Postgres>,
    dataset_id: &str,
    version: i32,
) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO scarlett_dataset_versions(id,"datasetId",version,"createdAt","createdAtZ")
        VALUES(gen_random_uuid()::text,$1,$2,now(),now())"#,
    )
    .bind(dataset_id)
    .bind(version)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn prepare_items(
    tx: &mut Transaction<'_, Postgres>,
    dataset_id: &str,
    items: &[Value],
    context: Option<&Value>,
) -> Result<(Vec<HistoryGroup>, InsertPlan), WriteFailure> {
    let external_ids = collect_external_ids(items);
    let groups = if external_ids.is_empty() {
        Vec::new()
    } else {
        fetch_identity_history(tx, dataset_id, &external_ids).await?
    };
    let plan = plan_dataset_items(items, &groups, context)?;
    Ok((groups, plan))
}

fn replay_projection(groups: &[HistoryGroup], index: usize) -> Result<&str, WriteFailure> {
    groups
        .get(index)
        .and_then(|group| group.current_projection.as_deref())
        .ok_or(WriteFailure::InconsistentPlan)
}

pub(super) async fn add_item(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    scope: &StoredScope,
) -> Response {
    let query_context = request
        .uri()
        .query()
        .and_then(|query| query_value(query, "requestContext"));
    let (headers, item) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    if let Some(rejection) = reject_item(&item) {
        return item_rejection_response(rejection, &headers);
    }
    let context = effective_request_context(&item, query_context.as_deref(), &headers);
    if has_nonfinite_number(&context) {
        return item_rejection_response(ItemRejection::NonFinitePayload, &headers);
    }
    match write_single(pool, dataset_id, &item, &context, scope).await {
        Ok(body) => native_raw_json(StatusCode::OK, body, &headers),
        Err(failure) => failure.response(SINGLE_ERROR, &headers),
    }
}

async fn write_single(
    pool: &PgPool,
    dataset_id: &str,
    item: &Value,
    context: &Value,
    scope: &StoredScope,
) -> Result<String, WriteFailure> {
    let mut tx = pool.begin().await?;
    let owner = lock_owner(&mut tx, dataset_id, scope).await?;
    ItemSchemas::load(&mut tx, dataset_id)
        .await?
        .check(item)
        .map_err(WriteFailure::Schema)?;
    let (groups, plan) = prepare_items(
        &mut tx,
        dataset_id,
        std::slice::from_ref(item),
        Some(context),
    )
    .await?;
    let body = match plan.resolutions.first() {
        Some(ItemResolution::Replayed(index)) => groups
            .into_iter()
            .nth(*index)
            .and_then(|group| group.current_projection)
            .ok_or(WriteFailure::InconsistentPlan)?,
        Some(ItemResolution::Inserted(index)) => {
            let item = plan
                .inserts
                .get(*index)
                .ok_or(WriteFailure::InconsistentPlan)?;
            let version = bump_version(&mut tx, dataset_id).await?;
            let (body, _) = insert_planned_item(
                &mut tx,
                dataset_id,
                version,
                item,
                Some(context),
                owner.as_ref(),
                ITEM_RESPONSE_LIMIT,
            )
            .await?
            .ok_or(WriteFailure::Limit)?;
            record_version(&mut tx, dataset_id, version).await?;
            body
        }
        None => return Err(WriteFailure::InconsistentPlan),
    };
    tx.commit().await?;
    Ok(body)
}

pub(super) async fn batch_add_items(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    scope: &StoredScope,
) -> Response {
    let (headers, value) = match parse_body(request).await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let Some(items) = value.get("items").and_then(Value::as_array) else {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({
                "error":"Invalid request body",
                "issues":[validation_issue(&value, "items", "array")]
            }),
            &headers,
        );
    };
    if let Some(rejection) = items.iter().find_map(reject_item) {
        return item_rejection_response(rejection, &headers);
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return WriteFailure::from(error).response(BATCH_ERROR, &headers),
    };
    let owner = match lock_owner(&mut tx, dataset_id, scope).await {
        Ok(owner) => owner,
        Err(failure) => return failure.response(BATCH_ERROR, &headers),
    };
    if items.is_empty() {
        return native_json(StatusCode::OK, json!({"items":[],"count":0}), &headers);
    }
    match write_batch(tx, dataset_id, items, &owner).await {
        Ok(body) => native_raw_json(StatusCode::OK, body, &headers),
        Err(failure) => failure.response(BATCH_ERROR, &headers),
    }
}

async fn write_batch(
    mut tx: Transaction<'_, Postgres>,
    dataset_id: &str,
    items: &[Value],
    owner: &DatasetOwner,
) -> Result<String, WriteFailure> {
    ItemSchemas::load(&mut tx, dataset_id)
        .await?
        .check_batch(items)
        .map_err(WriteFailure::Schema)?;
    let (groups, plan) = prepare_items(&mut tx, dataset_id, items, None).await?;
    let (mut response, copies) = plan_batch_response(&plan, &groups)?;
    let inserted = stage_batch(
        &mut tx,
        dataset_id,
        owner,
        plan.inserts.iter().zip(copies),
        &mut response,
    )
    .await?;
    let body = response.encode(&plan.resolutions, &groups, &inserted)?;
    tx.commit().await?;
    Ok(body)
}

fn plan_batch_response(
    plan: &InsertPlan,
    groups: &[HistoryGroup],
) -> Result<(BatchResponse, Vec<usize>), WriteFailure> {
    let mut response = BatchResponse::new(plan.resolutions.len())?;
    let mut copies = vec![0; plan.inserts.len()];
    for resolution in &plan.resolutions {
        match *resolution {
            ItemResolution::Replayed(index) => {
                let bytes = groups
                    .get(index)
                    .and_then(|group| group.current_projection_bytes)
                    .ok_or(WriteFailure::InconsistentPlan)?;
                response.charge(bytes, replay_projection(groups, index)?.len(), 1)?;
            }
            ItemResolution::Inserted(index) => {
                let copies = copies
                    .get_mut(index)
                    .ok_or(WriteFailure::InconsistentPlan)?;
                *copies += 1;
            }
        }
    }
    Ok((response, copies))
}

async fn stage_batch<'a>(
    tx: &mut Transaction<'_, Postgres>,
    dataset_id: &str,
    owner: &DatasetOwner,
    items: impl ExactSizeIterator<Item = (&'a Value, usize)>,
    response: &mut BatchResponse,
) -> Result<Vec<String>, WriteFailure> {
    if items.len() == 0 {
        return Ok(Vec::new());
    }
    let version = bump_version(tx, dataset_id).await?;
    let mut inserted = Vec::with_capacity(items.len());
    for (item, copies) in items {
        let limit = response
            .remaining
            .checked_div(copies)
            .ok_or(WriteFailure::InconsistentPlan)?;
        let (body, bytes) = insert_planned_item(
            tx,
            dataset_id,
            version,
            item,
            item.get("requestContext"),
            owner.as_ref(),
            limit,
        )
        .await?
        .ok_or(WriteFailure::Limit)?;
        response.charge(bytes, body.len(), copies)?;
        inserted.push(body);
    }
    record_version(tx, dataset_id, version).await?;
    Ok(inserted)
}

struct BatchResponse {
    prefix: String,
    remaining: usize,
    wire_bytes: usize,
}

impl BatchResponse {
    fn new(count: usize) -> Result<Self, WriteFailure> {
        let prefix = format!("{{\"count\":{count},\"items\":[");
        let remaining = ITEM_RESPONSE_LIMIT
            .checked_sub(prefix.len() + 2)
            .and_then(|budget| budget.checked_sub(count.saturating_sub(1)))
            .ok_or(WriteFailure::Limit)?;
        Ok(Self {
            prefix,
            remaining,
            wire_bytes: count.saturating_sub(1) + 2,
        })
    }

    fn charge(&mut self, bytes: i32, wire_bytes: usize, copies: usize) -> Result<(), WriteFailure> {
        let bytes = usize::try_from(bytes).map_err(|_| WriteFailure::InconsistentPlan)?;
        if wire_bytes > bytes {
            return Err(WriteFailure::InconsistentPlan);
        }
        self.remaining = bytes
            .checked_mul(copies)
            .and_then(|bytes| self.remaining.checked_sub(bytes))
            .ok_or(WriteFailure::Limit)?;
        self.wire_bytes += wire_bytes * copies;
        Ok(())
    }

    fn encode(
        self,
        resolutions: &[ItemResolution],
        groups: &[HistoryGroup],
        inserted: &[String],
    ) -> Result<String, WriteFailure> {
        let mut body = self.prefix;
        body.try_reserve_exact(self.wire_bytes)
            .map_err(WriteFailure::Allocation)?;
        for (position, resolution) in resolutions.iter().enumerate() {
            if position != 0 {
                body.push(',');
            }
            let projection = match *resolution {
                ItemResolution::Replayed(index) => replay_projection(groups, index)?,
                ItemResolution::Inserted(index) => inserted
                    .get(index)
                    .map(String::as_str)
                    .ok_or(WriteFailure::InconsistentPlan)?,
            };
            body.push_str(projection);
        }
        body.push_str("]}");
        Ok(body)
    }
}
