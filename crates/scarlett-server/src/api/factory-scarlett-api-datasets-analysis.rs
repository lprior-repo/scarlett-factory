use super::super::factory_request_auth::{RequestAuthError, resolve_request_auth};
use super::structured::{generate_clusters, generate_items, load_dataset_details};
use super::*;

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
    let allowed = if body.get("experimentIds").is_some() {
        &["experimentIds", "baselineId"][..]
    } else {
        &["experimentIdA", "experimentIdB"][..]
    };
    if let Some(response) = reject_unknown_fields(&body, allowed, &headers) {
        return response;
    }
    let (submitted_ids, submitted_baseline) = if let Some(ids) =
        body.get("experimentIds").and_then(Value::as_array)
    {
        if ids.len() > 10 {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"experimentIds","message":"Too big: expected array to have <=10 items"}]}),
                &headers,
            );
        }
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
    let mut seen_ids = HashSet::with_capacity(submitted_ids.len());
    if submitted_ids.iter().any(|id| !seen_ids.insert(*id)) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"compareExperiments requires at least 2 distinct experiment IDs."}),
            &headers,
        );
    }
    let experiment_ids = submitted_ids
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let baseline_id = submitted_baseline.map_or(experiment_ids[0].as_str(), |baseline| baseline);
    if !experiment_ids.iter().any(|id| id.as_str() == baseline_id) {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"baselineId","message":"baselineId must be one of experimentIds"}]}),
            &headers,
        );
    }
    match sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM scarlett_datasets WHERE id=$1)",
    )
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

    let scoped_experiment_count = match sqlx::query_scalar::<_, i64>(
        "SELECT count(*) FROM scarlett_experiments WHERE \"datasetId\"=$1 AND id=ANY($2)",
    )
    .bind(dataset_id)
    .bind(&experiment_ids)
    .fetch_one(pool)
    .await
    {
        Ok(count) => count,
        Err(_) => {
            return native_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Error comparing experiments"}),
                &headers,
            );
        }
    };
    if scoped_experiment_count != experiment_ids.len() as i64 {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Experiment not found in dataset"}),
            &headers,
        );
    }
    let scores_table_available = match sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.scarlett_scorers') IS NOT NULL",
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
    let mut scorers_by_experiment = HashMap::with_capacity(experiment_ids.len());
    let mut item_ids = Vec::new();
    let mut seen_item_ids = HashSet::new();
    let mut all_scorer_ids = Vec::new();
    let mut seen_scorer_ids = HashSet::new();

    for experiment_id in &experiment_ids {
        let version = match sqlx::query_scalar::<_, Option<i32>>(
            "SELECT \"datasetVersion\" FROM scarlett_experiments WHERE id=$1 AND \"datasetId\"=$2",
        )
        .bind(experiment_id)
        .bind(dataset_id)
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
            "SELECT \"itemId\",input,\"groundTruth\",output FROM scarlett_experiment_results WHERE \"experimentId\"=$1 ORDER BY \"startedAt\" ASC,id ASC",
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
                "SELECT \"scorerId\",\"entityId\",score FROM public.scarlett_scorers WHERE \"runId\"=$1 AND \"userId\" IS NOT DISTINCT FROM $2 AND \"organizationId\" IS NOT DISTINCT FROM $3 ORDER BY \"createdAt\" DESC",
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
        let mut scorer_ids = HashSet::with_capacity(grouped.len());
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
            scorer_ids.insert(scorer_id);
        }
        scorers_by_experiment.insert(experiment_id.as_str(), scorer_ids);
        scores_by_experiment.insert(experiment_id.clone(), per_item);
    }

    let baseline_scorers = scorers_by_experiment.get(baseline_id);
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
                let contender = scorers_by_experiment.get(experiment_id.as_str());
                let scores = all_scorer_ids
                    .iter()
                    .filter(|id| {
                        experiment_id == baseline_id
                            || baseline_scorers.is_some_and(|ids| ids.contains(*id))
                            || contender.is_some_and(|ids| ids.contains(*id))
                    })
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

#[path = "factory-scarlett-api-datasets-output-processor.rs"]
pub(super) mod output_processor;
#[path = "factory-scarlett-api-datasets-targeted-results.rs"]
pub(super) mod targeted_results;
#[path = "factory-scarlett-api-datasets-targeted-run.rs"]
pub(super) mod targeted_run;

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
    let value = match super::experiments::input::decode_json(&bytes) {
        Some(value) if value.is_object() => value,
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
    let value = match super::experiments::input::decode_json(&bytes) {
        Some(value) if value.is_object() => value,
        _ => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                &headers,
            );
        }
    };
    let mut issues = Vec::new();
    if let Some(object) = value.as_object() {
        for key in object
            .keys()
            .filter(|key| !["modelId", "items", "availableTags", "prompt"].contains(&key.as_str()))
        {
            issues.push(json!({"field":key,"message":"Unrecognized key"}));
        }
    }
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
            if let Some(object) = item.as_object() {
                for key in object.keys().filter(|key| {
                    !["id", "input", "output", "error", "scores", "existingTags"]
                        .contains(&key.as_str())
                }) {
                    issues.push(
                        json!({"field":format!("{prefix}.{key}"),"message":"Unrecognized key"}),
                    );
                }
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
