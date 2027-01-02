use super::*;

pub(in super::super) fn query_in_scope(query: &str, scope: &StoredScope) -> bool {
    query_value(query, "organizationId").is_none_or(|id| id == scope.org_id())
        && query_value(query, "projectId").is_none_or(|id| id == scope.project_key())
}

pub(super) fn experiment_not_found(id: &str, headers: &HeaderMap) -> Response {
    native_json(
        StatusCode::NOT_FOUND,
        json!({"error":format!("Experiment not found: {id}")}),
        headers,
    )
}

pub(in super::super) async fn list_experiment_results(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    query: &str,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let (page, per_page) = page_window(query, 10);
    let offset = page.saturating_mul(per_page);
    let status = query_value(query, "status");
    if let Some(status) = status.as_deref()
        && !matches!(status, "needs-review" | "reviewed" | "complete")
    {
        return invalid_query(
            "status",
            "Invalid option: expected one of \"needs-review\"|\"reviewed\"|\"complete\"",
            headers,
        );
    }
    let tags = Some(nonblank_values(query, "tags")).filter(|tags| !tags.is_empty());
    let (sort_column, sort_direction) =
        match parse_order_by(query, &["startedAt", "createdAt"], headers) {
            Ok(order) => order.unwrap_or(("startedAt", "ASC")),
            Err(response) => return response,
        };
    let projection =
        super::super::analysis::targeted_results::experiment_result_projection(r#"e."targetType""#);
    let query = format!(
        r#"SELECT
           (SELECT COALESCE(jsonb_agg(({projection}) || COALESCE((
                SELECT jsonb_build_object('scores', j.scores)
                FROM scarlett_experiment_scorer_jobs j WHERE j."resultId"=r.id
                    AND j."experimentId"=e.id AND j.scores IS NOT NULL
            ), '{{}}'::jsonb) ORDER BY r."{sort_column}" {sort_direction},r.id {sort_direction}),'[]'::jsonb)
            FROM (SELECT * FROM scarlett_experiment_results
                  WHERE "experimentId"=e.id AND ($3::text IS NULL OR status=$3)
                    AND ($4::text[] IS NULL OR tags @> to_jsonb($4::text[]))
                  ORDER BY "{sort_column}" {sort_direction},id {sort_direction} LIMIT $5 OFFSET $6) r),
           (SELECT count(*) FROM scarlett_experiment_results
            WHERE "experimentId"=e.id AND ($3::text IS NULL OR status=$3)
              AND ($4::text[] IS NULL OR tags @> to_jsonb($4::text[])))
           FROM scarlett_experiments e WHERE e.id=$1 AND e."datasetId"=$2
              AND e."organizationId"=$7
              AND e."projectId"=$8"#,
    );
    let result = sqlx::query_as::<_, (Value, i64)>(&query)
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(status)
        .bind(tags)
        .bind(per_page)
        .bind(offset)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_optional(pool)
        .await;
    match result {
        Ok(Some((results, total))) => native_json(
            StatusCode::OK,
            json!({"results":results,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}),
            headers,
        ),
        Ok(None) => experiment_not_found(experiment_id, headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing experiment results"}),
            headers,
        ),
    }
}

pub(in super::super) async fn get_dataset_experiment(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    dataset_id: &str,
    experiment_id: &str,
) -> Response {
    let sql = format!(
        "SELECT {EXPERIMENT_JSON_PROJECTION} FROM scarlett_experiments e WHERE id=$1 AND \"datasetId\"=$2 AND \"organizationId\"=$3 AND \"projectId\"=$4"
    );
    match sqlx::query_scalar::<_, Value>(&sql)
        .bind(experiment_id)
        .bind(dataset_id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .fetch_optional(pool)
        .await
    {
        Ok(Some(experiment)) => native_json(StatusCode::OK, experiment, headers),
        Ok(None) => experiment_not_found(experiment_id, headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error getting experiment"}),
            headers,
        ),
    }
}

pub(in super::super) async fn experiments(
    pool: &PgPool,
    scope: &StoredScope,
    method: Method,
    path: &str,
    query: &str,
    headers: &HeaderMap,
) -> Response {
    let segments: Vec<&str> = path
        .trim_start_matches("/api/experiments")
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    match (method, segments.as_slice()) {
        (Method::GET, []) => list_experiments(pool, scope, headers, query, None).await,
        (Method::GET, ["review-summary"]) => review_summary(pool, scope, headers).await,
        (Method::GET, [id]) => get_any_experiment(pool, scope, headers, id, query).await,
        (Method::DELETE, [_]) if !query_in_scope(query, scope) => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found"}),
            headers,
        ),
        (Method::DELETE, [id]) => delete_experiment(pool, scope, headers, None, id).await,
        _ => native_json(StatusCode::NOT_FOUND, json!({"error":"Not found"}), headers),
    }
}

async fn review_summary(pool: &PgPool, scope: &StoredScope, headers: &HeaderMap) -> Response {
    let counts = sqlx::query_scalar::<_, Value>(
        r#"SELECT COALESCE(jsonb_agg(jsonb_build_object(
               'experimentId',"experimentId",'total',total,'needsReview',needs_review,
               'reviewed',reviewed,'complete',complete) ORDER BY first_seen,"experimentId"),'[]'::jsonb)
           FROM (
               SELECT r."experimentId",min(r."createdAt") AS first_seen,count(*) AS total,
                      count(*) FILTER (WHERE r.status='needs-review') AS needs_review,
                      count(*) FILTER (WHERE r.status='reviewed') AS reviewed,
                      count(*) FILTER (WHERE r.status='complete') AS complete
               FROM scarlett_experiment_results r
               JOIN scarlett_experiments e ON e.id=r."experimentId"
               WHERE e."organizationId"=$1 AND e."projectId"=$2
               GROUP BY r."experimentId"
           ) summary"#,
    )
    .bind(&scope.org_id())
    .bind(&scope.project_key())
    .fetch_one(pool)
    .await;
    match counts {
        Ok(counts) => native_json(StatusCode::OK, json!({"counts":counts}), headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error getting review summary"}),
            headers,
        ),
    }
}

async fn get_any_experiment(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    id: &str,
    query: &str,
) -> Response {
    let sql = format!(
        r#"SELECT {EXPERIMENT_JSON_PROJECTION} FROM scarlett_experiments e
           WHERE id=$1 AND "organizationId"=$2 AND "projectId"=$3 AND $4"#
    );
    match sqlx::query_scalar::<_, Value>(&sql)
        .bind(id)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .bind(query_in_scope(query, scope))
        .fetch_optional(pool)
        .await
    {
        Ok(Some(experiment)) => native_json(StatusCode::OK, experiment, headers),
        Ok(None) => experiment_not_found(id, headers),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error getting experiment"}),
            headers,
        ),
    }
}

pub(in super::super) async fn list_experiments(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    query: &str,
    dataset_id: Option<&str>,
) -> Response {
    let (page, per_page) = page_window(query, 10);
    let trial_index = match query_value(query, "trialIndex").map(|value| value.parse::<i64>()) {
        None => None,
        Some(Ok(index)) if index >= 0 => Some(index),
        Some(Ok(_)) => {
            return invalid_query(
                "trialIndex",
                "Too small: expected number to be >=0",
                headers,
            );
        }
        Some(Err(_)) => {
            return invalid_query(
                "trialIndex",
                "Invalid input: expected number, received NaN",
                headers,
            );
        }
    };
    let target_type = match target_type_filter(query, headers) {
        Ok(target_type) => target_type,
        Err(response) => return response,
    };
    let (sort_column, order_direction) =
        match parse_order_by(query, &["createdAt", "status"], headers) {
            Ok(order) => order.unwrap_or(("createdAt", "DESC")),
            Err(response) => return response,
        };
    let offset = page.saturating_mul(per_page);
    let experiment_set_id = query_value(query, "experimentSetId");
    let comparison_id = query_value(query, "comparisonId");
    let variant_id = query_value(query, "variantId");
    let target_id = query_value(query, "targetId");
    let projection = EXPERIMENT_JSON_PROJECTION;
    let order = format!("e.\"{sort_column}\" {order_direction},e.id ASC");
    let sql = format!(
        "WITH filtered AS (SELECT * FROM scarlett_experiments e WHERE e.\"organizationId\"=$10 AND e.\"projectId\"=$11 AND ($1::text IS NULL OR e.\"datasetId\"=$1) AND ($2::text IS NULL OR e.\"experimentSetId\"=$2) AND ($3::text IS NULL OR e.\"comparisonId\"=$3) AND ($4::text IS NULL OR e.\"variantId\"=$4) AND ($5::bigint IS NULL OR e.\"trialIndex\"=$5) AND ($6::text IS NULL OR e.\"targetType\"=$6) AND ($7::text IS NULL OR e.\"targetId\"=$7)) SELECT COALESCE((SELECT jsonb_agg(({projection}) ORDER BY {order}) FROM (SELECT * FROM filtered e ORDER BY {order} LIMIT $8 OFFSET $9) e),'[]'::jsonb),(SELECT count(*) FROM filtered)"
    );
    let result = sqlx::query_as::<_, (Value, i64)>(&sql)
        .bind(dataset_id)
        .bind(experiment_set_id)
        .bind(comparison_id)
        .bind(variant_id)
        .bind(trial_index)
        .bind(target_type)
        .bind(target_id)
        .bind(per_page)
        .bind(offset)
        .bind(&scope.org_id())
        .bind(&scope.project_key())
        .fetch_one(pool)
        .await;
    match result {
        Ok((experiments, total)) => native_json(
            StatusCode::OK,
            json!({"experiments":experiments,"pagination":{"total":total,"page":page,"perPage":per_page,"hasMore":offset.saturating_add(per_page)<total}}),
            headers,
        ),
        Err(_) => native_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error":"Error listing experiments"}),
            headers,
        ),
    }
}
