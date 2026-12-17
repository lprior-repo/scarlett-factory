use super::super::factory_request_auth::{RequestAuthError, resolve_request_auth};
use super::structured::{generate_clusters, generate_items, load_dataset_details};
use super::*;
use chrono::Utc;

pub(super) async fn compare_experiments(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
) -> Response {
    let auth = match resolve_request_auth(&request) {
        Ok(auth) => auth,
        Err(error) => {
            let (status, message) = match error {
                RequestAuthError::AuthRequired => (StatusCode::UNAUTHORIZED, "unauthorized"),
                RequestAuthError::OrgRequired => (StatusCode::FORBIDDEN, "organization_required"),
            };
            return native_json(status, json!({"error": message}), request.headers());
        }
    };
    let (headers, body) = match parse_body_with_empty_issue(request, "Invalid input").await {
        Ok(parsed) => parsed,
        Err(response) => return response,
    };
    let (submitted_ids, submitted_baseline) =
        if let Some(ids) = body.get("experimentIds").and_then(Value::as_array) {
            let Some(ids) = ids.iter().map(Value::as_str).collect::<Option<Vec<_>>>() else {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Invalid request body"}),
                    &headers,
                );
            };
            (ids, body.get("baselineId").and_then(Value::as_str))
        } else if let (Some(id_a), Some(id_b)) = (
            body.get("experimentIdA").and_then(Value::as_str),
            body.get("experimentIdB").and_then(Value::as_str),
        ) {
            (vec![id_a, id_b], Some(id_a))
        } else {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        };
    if submitted_ids.len() < 2 {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"experimentIds","message":"Too small: expected array to have >=2 items"}]}),
            &headers,
        );
    }
    let mut experiment_ids = Vec::new();
    for id in submitted_ids {
        if !experiment_ids.iter().any(|existing| existing == id) {
            experiment_ids.push(id.to_owned());
        }
    }
    if experiment_ids.len() < 2 {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"compareExperiments requires at least 2 distinct experiment IDs."}),
            &headers,
        );
    }
    let baseline_id = submitted_baseline.map_or(experiment_ids[0].as_str(), |baseline| baseline);
    if !experiment_ids.iter().any(|id| id.as_str() == baseline_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"baselineId","message":"baselineId must be one of experimentIds"}]}),
            &headers,
        );
    }
    match sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM mastra_datasets WHERE id=$1)")
        .bind(dataset_id)
        .fetch_one(pool)
        .await
    {
        Ok(true) => {}
        Ok(false) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error comparing experiments"}),
                &headers,
            );
        }
    }

    let scores_table_available = match sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.mastra_scorers') IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    {
        Ok(available) => available,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error comparing experiments"}),
                &headers,
            );
        }
    };
    let mut versions = HashMap::with_capacity(experiment_ids.len());
    let mut results_by_experiment = HashMap::with_capacity(experiment_ids.len());
    let mut scores_by_experiment = HashMap::with_capacity(experiment_ids.len());
    let mut item_ids = Vec::new();
    let mut seen_item_ids = HashSet::new();
    let mut all_scorer_ids = Vec::new();
    let mut seen_scorer_ids = HashSet::new();

    for experiment_id in &experiment_ids {
        let version = match sqlx::query_scalar::<_, Option<i32>>(
            "SELECT \"datasetVersion\" FROM mastra_experiments WHERE id=$1",
        )
        .bind(experiment_id)
        .fetch_optional(pool)
        .await
        {
            Ok(Some(version)) => version,
            Ok(None) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":format!("Error comparing experiments: Experiment not found: {experiment_id}")}),
                    &headers,
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error comparing experiments"}),
                    &headers,
                );
            }
        };
        versions.insert(experiment_id.clone(), version);
        let results = match sqlx::query_as::<_, (String, Value, Option<Value>, Option<Value>)>(
            "SELECT \"itemId\",input,\"groundTruth\",output FROM mastra_experiment_results WHERE \"experimentId\"=$1 ORDER BY \"startedAt\" ASC,id ASC",
        )
        .bind(experiment_id)
        .fetch_all(pool)
        .await
        {
            Ok(results) => results,
            Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error comparing experiments"}), &headers),
        };
        let mut by_item = HashMap::with_capacity(results.len());
        for (item_id, input, ground_truth, output) in results {
            if seen_item_ids.insert(item_id.clone()) {
                item_ids.push(item_id.clone());
            }
            by_item.insert(item_id, (input, ground_truth, output));
        }
        results_by_experiment.insert(experiment_id.clone(), by_item);

        let score_rows = if scores_table_available {
            match sqlx::query_as::<_, (String, String, Option<f64>)>(
                "SELECT \"scorerId\",\"entityId\",score FROM public.mastra_scorers WHERE \"runId\"=$1 AND \"userId\" IS NOT DISTINCT FROM $2 AND \"organizationId\" IS NOT DISTINCT FROM $3 ORDER BY \"createdAt\" DESC",
            )
            .bind(experiment_id)
            .bind(&auth.user_id)
            .bind(&auth.org_id)
            .fetch_all(pool)
            .await
            {
                Ok(scores) => scores,
                Err(_) => return native_json(StatusCode::INTERNAL_SERVER_ERROR, json!({"error":"Error comparing experiments"}), &headers),
            }
        } else {
            Vec::new()
        };
        let mut grouped: HashMap<String, HashMap<String, Vec<Option<f64>>>> = HashMap::new();
        for (scorer_id, item_id, score) in score_rows {
            if seen_scorer_ids.insert(scorer_id.clone()) {
                all_scorer_ids.push(scorer_id.clone());
            }
            grouped
                .entry(scorer_id)
                .or_default()
                .entry(item_id)
                .or_default()
                .push(score);
        }
        let mut per_item = HashMap::new();
        for (scorer_id, items) in grouped {
            for (item_id, attempts) in items {
                let first = attempts.first().copied().flatten();
                let scores: Vec<_> = attempts.iter().filter_map(|score| *score).collect();
                let score = if scores.is_empty() {
                    first
                } else {
                    Some(scores.iter().sum::<f64>() / scores.len() as f64)
                };
                per_item
                    .entry(item_id)
                    .or_insert_with(HashMap::new)
                    .insert(scorer_id.clone(), score);
            }
        }
        scores_by_experiment.insert(experiment_id.clone(), per_item);
    }

    let mut items = Vec::with_capacity(item_ids.len());
    for item_id in item_ids {
        let mut source = None;
        let mut results = serde_json::Map::with_capacity(experiment_ids.len());
        for experiment_id in &experiment_ids {
            let result = results_by_experiment
                .get(experiment_id)
                .and_then(|by_item| by_item.get(&item_id));
            if source.is_none() {
                source = result;
            }
            if let Some((_, _, output)) = result {
                let scores = all_scorer_ids
                    .iter()
                    .map(|scorer_id| {
                        let score = scores_by_experiment
                            .get(experiment_id)
                            .and_then(|by_item| by_item.get(&item_id))
                            .and_then(|by_scorer| by_scorer.get(scorer_id))
                            .copied()
                            .flatten();
                        (
                            scorer_id.clone(),
                            score.map_or(Value::Null, |score| json!(score)),
                        )
                    })
                    .collect::<serde_json::Map<_, _>>();
                results.insert(
                    experiment_id.clone(),
                    json!({"output":output,"scores":scores}),
                );
            } else {
                results.insert(experiment_id.clone(), Value::Null);
            }
        }
        let (input, ground_truth) =
            source.map_or((Value::Null, Value::Null), |(input, ground_truth, _)| {
                (
                    input.clone(),
                    ground_truth.clone().map_or(Value::Null, |value| value),
                )
            });
        items.push(json!({
            "itemId":item_id,
            "input":input,
            "groundTruth":ground_truth,
            "results":results
        }));
    }
    native_json(
        StatusCode::OK,
        json!({"baselineId":baseline_id,"items":items}),
        &headers,
    )
}

pub(super) async fn run_experiment_item(
    _original: State<Original>,
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
    experiment_id: &str,
    item_id: &str,
) -> Response {
    let headers = request.headers().clone();
    let bytes = match axum::body::to_bytes(request.into_body(), BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let value = if bytes.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) if value.is_object() => value,
            _ => {
                return native_json(
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Invalid request body"}),
                    &headers,
                );
            }
        }
    };
    if value
        .get("attempt")
        .is_some_and(|attempt| {
            !attempt.is_number()
                || attempt
                    .as_f64()
                    .is_none_or(|number| number.fract() != 0.0 || number < 0.0 || number > i32::MAX as f64)
        })
        || value
            .get("requestContext")
            .is_some_and(|context| !context.is_object())
    {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body"}),
            &headers,
        );
    }
    let attempt = value
        .get("attempt")
        .and_then(Value::as_f64)
        .map_or(0_i32, |number| number as i32);
    let dataset = match sqlx::query_as::<_, (Option<Value>, Option<String>, Option<String>)>(
        "SELECT \"scorerIds\",\"organizationId\",\"projectId\" FROM mastra_datasets WHERE id=$1",
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await
    {
        Ok(Some(dataset)) => dataset,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error running experiment item"}),
                &headers,
            );
        }
    };
    let experiment = sqlx::query_as::<_, (Option<String>, String, Option<i32>, Option<String>, Option<String>, Option<String>, Option<Value>)>(
        "SELECT \"targetType\",status,\"datasetVersion\",\"targetId\",\"organizationId\",\"projectId\",\"scorerIds\" FROM mastra_experiments WHERE id=$1 AND \"datasetId\"=$2",
    )
    .bind(experiment_id)
    .bind(dataset_id)
    .fetch_optional(pool)
    .await;
    let (target_type, status, dataset_version, target_id, experiment_organization, experiment_project, experiment_scorer_ids) =
        match experiment {
            Ok(Some(experiment)) => experiment,
            Ok(None) => {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Experiment not found: {experiment_id}")}),
                    &headers,
                );
            }
            Err(_) => {
                return native_json(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({"error":"Error running experiment item"}),
                    &headers,
                );
            }
        };
    if target_type.is_none() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":format!("Experiment {experiment_id} has no target; ingest results via submitExperimentResult instead")}),
            &headers,
        );
    }
    if status == "completed" || status == "failed" {
        return native_json(
            StatusCode::CONFLICT,
            json!({"error":format!("Experiment {experiment_id} is already {status}; no further items can be run")}),
            &headers,
        );
    }
    let target_id = match target_id {
        Some(target_id) => target_id,
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":format!("Experiment {experiment_id} has no target; results must be ingested via submitExperimentResult")}),
                &headers,
            );
        }
    };
    let pinned = if let Some(version) = dataset_version {
        sqlx::query_as::<_, (Value, Option<Value>, Option<Value>, i32, Option<Value>)>(
            "SELECT input,\"groundTruth\",metadata,\"datasetVersion\",\"scorerIds\" FROM mastra_dataset_items WHERE id=$1 AND \"datasetId\"=$2 AND \"datasetVersion\"<=$3 AND (\"validTo\" IS NULL OR \"validTo\">$3) AND NOT \"isDeleted\" ORDER BY \"datasetVersion\" DESC LIMIT 1",
        )
        .bind(item_id)
        .bind(dataset_id)
        .bind(version)
        .fetch_optional(pool)
        .await
    } else {
        sqlx::query_as::<_, (Value, Option<Value>, Option<Value>, i32, Option<Value>)>(
            "SELECT input,\"groundTruth\",metadata,\"datasetVersion\",\"scorerIds\" FROM mastra_dataset_items WHERE id=$1 AND \"datasetId\"=$2 AND \"validTo\" IS NULL AND NOT \"isDeleted\" LIMIT 1",
        )
        .bind(item_id)
        .bind(dataset_id)
        .fetch_optional(pool)
        .await
    };
    let pinned = match pinned {
        Ok(Some(pinned)) => TargetedItem {
            input: pinned.0,
            ground_truth: pinned.1,
            metadata: pinned.2,
            dataset_version: pinned.3,
            scorer_ids: pinned.4,
        },
        Ok(None) => {
            let version = dataset_version.map_or("undefined".to_owned(), |value| value.to_string());
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":format!("Item {item_id} not found in dataset {dataset_id} at version {version}")}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error running experiment item"}),
                &headers,
            );
        }
    };
    let organization_id = experiment_organization.or(dataset.1);
    let project_id = experiment_project.or(dataset.2);
    let started_at = Utc::now();
    let completed_at = Utc::now();
    match target_type.as_str() {
        "workflow" => {
            if !super::super::factory_mastra_api_workflows::workflow_is_registered(&target_id) {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Target not found: workflow \"{target_id}\"")}),
                    &headers,
                );
            }
            if !super::super::factory_mastra_api_workflows::is_processor_workflow(&target_id) {
                return native_json(
                    StatusCode::NOT_IMPLEMENTED,
                    json!({"error":"native_route_unavailable: workflow execution unsupported for non-processor targets"}),
                    &headers,
                );
            }
            let run_id = format!(
                "targeted-{experiment_id}-{item_id}-{attempt}-{}",
                started_at.timestamp_nanos_opt().unwrap_or(0)
            );
            let execution = match scorer_config_error(
                experiment_scorer_ids.as_ref(),
                pinned.scorer_ids.as_ref(),
                dataset.0.as_ref(),
            ) {
                Some(scorer_error) => TargetedExecution {
                    output: None,
                    error: Some(scorer_error),
                },
                None => execute_processor_target(&target_id, &run_id, &pinned.input),
            };
            settle_targeted_result(
                pool,
                &headers,
                experiment_id,
                dataset_id,
                item_id,
                attempt,
                &pinned,
                &execution,
                organization_id,
                project_id,
                target_type.as_str(),
                started_at,
                completed_at,
            )
            .await
        }
        "agent" => {
            if !super::super::factory_mastra_api_agents::agent_is_registered(&target_id) {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Target not found: agent \"{target_id}\"")}),
                    &headers,
                );
            }
            native_json(
                StatusCode::NOT_IMPLEMENTED,
                json!({"error":"native_route_unavailable: agent execution unsupported for targeted experiments"}),
                &headers,
            )
        }
        "scorer" => {
            if !super::super::factory_mastra_api_scores::scorer_is_registered(&target_id) {
                return native_json(
                    StatusCode::NOT_FOUND,
                    json!({"error":format!("Target not found: scorer \"{target_id}\"")}),
                    &headers,
                );
            }
            native_json(
                StatusCode::NOT_IMPLEMENTED,
                json!({"error":"native_route_unavailable: scorer target execution unsupported"}),
                &headers,
            )
        }
        other => native_json(
            StatusCode::NOT_FOUND,
            json!({"error":format!("Target not found: {other} \"{target_id}\"")}),
            &headers,
        ),
    }
}

pub(super) async fn generate_dataset_items(
    pool: &PgPool,
    request: Request,
    dataset_id: &str,
) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    if bytes.is_empty() {
        return empty_body_error(&headers);
    }
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) if value.is_object() => value,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let mut issues = Vec::new();
    for field in ["modelId", "prompt"] {
        if let Some(issue) = validation_issue(&value, field, "string") {
            issues.push(issue);
        }
    }
    if value.get("count").is_some_and(|count| !count.is_number())
        && let Some(issue) = validation_issue(&value, "count", "number")
    {
        issues.push(issue);
    }
    if let Some(count) = value.get("count").and_then(Value::as_f64) {
        if count.fract() != 0.0 {
            issues.push(
                json!({"field":"count","message":"Invalid input: expected int, received number"}),
            );
        } else if count < 1.0 {
            issues.push(json!({"field":"count","message":"Too small: expected number to be >=1"}));
        } else if count > 50.0 {
            issues.push(json!({"field":"count","message":"Too big: expected number to be <=50"}));
        }
    }
    if let Some(context) = value.get("agentContext") {
        if !context.is_object() {
            issues.push(json!({"field":"agentContext","message":format!("Invalid input: expected object, received {}", json_type_name(Some(context)))}));
        } else {
            for field in ["description", "instructions"] {
                if context.get(field).is_none() {
                    continue;
                }
                if let Some(issue) = validation_issue(context, field, "string") {
                    issues.push(
                        json!({"field":format!("agentContext.{field}"),"message":issue["message"]}),
                    );
                }
            }
            if context.get("tools").is_some_and(|tools| {
                !tools
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            }) {
                issues.push(json!({"field":"agentContext.tools","message":"Invalid input: expected array of strings"}));
            }
        }
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let dataset = match load_dataset_details(pool, dataset_id).await {
        Ok(Some(dataset)) => dataset,
        Ok(None) => {
            return native_json(
                StatusCode::NOT_FOUND,
                json!({"error":"Dataset not found"}),
                &headers,
            );
        }
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error generating dataset items"}),
                &headers,
            );
        }
    };
    let count = value.get("count").and_then(Value::as_f64).unwrap_or(5.0) as usize;
    match generate_items(
        &dataset,
        value["modelId"].as_str().unwrap_or_default(),
        count,
        value["prompt"].as_str().unwrap_or_default(),
        value.get("agentContext"),
    )
    .await
    {
        Ok(output) => native_json(StatusCode::OK, output, &headers),
        Err((status, message)) => native_json(status, json!({"error":message}), &headers),
    }
}

pub(super) async fn cluster_failures(request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = parts.headers.clone();
    let bytes = match axum::body::to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    if bytes.is_empty() {
        return empty_body_error(&headers);
    }
    let value = match serde_json::from_slice::<Value>(&bytes) {
        Ok(value) if value.is_object() => value,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let mut issues = Vec::new();
    if let Some(issue) = validation_issue(&value, "modelId", "string") {
        issues.push(issue);
    }
    if let Some(issue) = validation_issue(&value, "items", "array") {
        issues.push(issue);
    } else if let Some(items) = value.get("items").and_then(Value::as_array) {
        for (index, item) in items.iter().enumerate() {
            let prefix = format!("items.{index}");
            if !item.is_object() {
                issues.push(json!({"field":prefix,"message":format!("Invalid input: expected object, received {}", json_type_name(Some(item)))}));
                continue;
            }
            if let Some(issue) = validation_issue(item, "id", "string") {
                issues.push(json!({"field":format!("{prefix}.id"),"message":issue["message"]}));
            }
            if item.get("input").is_none() {
                issues.push(json!({"field":format!("{prefix}.input"),"message":"Invalid input: expected nonoptional, received undefined"}));
            }
            if item.get("error").is_some_and(|error| !error.is_string()) {
                issues.push(json!({"field":format!("{prefix}.error"),"message":"Invalid input: expected string"}));
            }
            if item.get("scores").is_some_and(|scores| {
                !scores
                    .as_object()
                    .is_some_and(|scores| scores.values().all(Value::is_number))
            }) {
                issues.push(json!({"field":format!("{prefix}.scores"),"message":"Invalid input: expected record of numbers"}));
            }
            if item.get("existingTags").is_some_and(|tags| {
                !tags
                    .as_array()
                    .is_some_and(|tags| tags.iter().all(Value::is_string))
            }) {
                issues.push(json!({"field":format!("{prefix}.existingTags"),"message":"Invalid input: expected array of strings"}));
            }
        }
    }
    if let Some(items) = value.get("items").and_then(Value::as_array) {
        if items.is_empty() {
            issues.push(
                json!({"field":"items","message":"Too small: expected array to have >=1 items"}),
            );
        } else if items.len() > 200 {
            issues.push(
                json!({"field":"items","message":"Too big: expected array to have <=200 items"}),
            );
        }
    }
    if value.get("availableTags").is_some_and(|tags| {
        !tags
            .as_array()
            .is_some_and(|tags| tags.iter().all(Value::is_string))
    }) {
        issues.push(
            json!({"field":"availableTags","message":"Invalid input: expected array of strings"}),
        );
    }
    if value
        .get("prompt")
        .is_some_and(|prompt| !prompt.is_string())
    {
        issues.push(json!({"field":"prompt","message":"Invalid input: expected string"}));
    }
    if !issues.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issues}),
            &headers,
        );
    }
    let available_tags: Vec<String> = value["availableTags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let items = value["items"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match generate_clusters(
        value["modelId"].as_str().unwrap_or_default(),
        items,
        &available_tags,
        value["prompt"].as_str().filter(|prompt| !prompt.is_empty()),
    )
    .await
    {
        Ok(output) => native_json(StatusCode::OK, output, &headers),
        Err((status, message)) => native_json(status, json!({"error":message}), &headers),
    }
}
