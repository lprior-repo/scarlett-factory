use super::super::factory_mastra_api_scores_json::{JsObject, JsValue, Malformed, parse};
use super::{
    ENTITY_TYPES, PROJ_COLS, RequestAuth, ScoreRow, internal_error, native_json, project_row,
};
use axum::{
    body::to_bytes,
    extract::Request,
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::Utc;
use mastra_contracts::v8_json_diagnostic::json_parse_error;
use serde_json::{Value, json};
use sqlx::PgPool;

const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn save(pool: &PgPool, auth: &RequestAuth, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body"}),
                headers,
            );
        }
    };
    if bytes.is_empty() {
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]}),
            headers,
        );
    }
    let parsed = match parse(&bytes) {
        Ok(value) => value,
        Err(Malformed) => return malformed_body(&bytes, headers),
    };
    let mut root = match parsed {
        JsValue::Object(object) => object,
        other => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"root","message":format!("Invalid input: expected object, received {}", other.type_name())}]}),
                headers,
            );
        }
    };
    let score_raw = match root.take("score") {
        Some(value) => value,
        None => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"score","message":"Invalid input: expected object, received undefined"}]}),
                headers,
            );
        }
    };
    let mut score = match score_raw {
        JsValue::Object(object) => object,
        other => {
            return native_json(
                StatusCode::BAD_REQUEST,
                json!({"error":"Invalid request body","issues":[{"field":"score","message":format!("Invalid input: expected object, received {}", other.type_name())}]}),
                headers,
            );
        }
    };
    let mut issues: Vec<ScoreIssue> = Vec::new();
    let required_string =
        |score: &mut JsObject, key: &'static str, issues: &mut Vec<ScoreIssue>| -> Option<String> {
            match score.take(key) {
                Some(JsValue::String(value)) => match strict_pg_text(&value) {
                    Ok(text) => Some(text),
                    Err(reason) => {
                        issues.push(ScoreIssue {
                            field: key,
                            message: format!("Invalid input: expected string, received {reason}"),
                        });
                        None
                    }
                },
                Some(value) => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: format!(
                            "Invalid input: expected string, received {}",
                            value.type_name()
                        ),
                    });
                    None
                }
                None => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: "Invalid input: expected string, received undefined".to_string(),
                    });
                    None
                }
            }
        };
    let scorer_id = required_string(&mut score, "scorerId", &mut issues);
    let entity_id = required_string(&mut score, "entityId", &mut issues);
    let run_id = required_string(&mut score, "runId", &mut issues);
    let mut score_value = match score.take("score") {
        Some(JsValue::Number(value)) if value.is_finite() => Some(value),
        Some(JsValue::Number(value)) => {
            let rendered = if value.is_nan() {
                "NaN"
            } else if value > 0.0 {
                "Infinity"
            } else {
                "-Infinity"
            };
            issues.push(ScoreIssue {
                field: "score",
                message: format!("Invalid input: expected number, received {rendered}"),
            });
            None
        }
        Some(value) => {
            issues.push(ScoreIssue {
                field: "score",
                message: format!(
                    "Invalid input: expected number, received {}",
                    value.type_name()
                ),
            });
            None
        }
        None => {
            issues.push(ScoreIssue {
                field: "score",
                message: "Invalid input: expected number, received undefined".to_string(),
            });
            None
        }
    };
    let source = match score.take("source") {
        Some(JsValue::String(value)) => match strict_pg_text(&value) {
            Ok(text) => {
                if text == "LIVE" || text == "TEST" {
                    Some(text)
                } else {
                    issues.push(ScoreIssue {
                        field: "source",
                        message: "Invalid option: expected one of \"LIVE\"|\"TEST\"".to_string(),
                    });
                    None
                }
            }
            Err(reason) => {
                issues.push(ScoreIssue {
                    field: "source",
                    message: format!("Invalid input: expected string, received {reason}"),
                });
                None
            }
        },
        _ => {
            issues.push(ScoreIssue {
                field: "source",
                message: "Invalid option: expected one of \"LIVE\"|\"TEST\"".to_string(),
            });
            None
        }
    };
    let output_raw = score.take("output");
    if output_raw.is_none() {
        issues.push(ScoreIssue {
            field: "output",
            message: "Invalid input: expected unknown, received undefined".to_string(),
        });
    }
    let required_record =
        |score: &mut JsObject, key: &'static str, issues: &mut Vec<ScoreIssue>| -> Option<String> {
            match score.take(key) {
                Some(value @ JsValue::Object(_)) => match validate_json_value(&value) {
                    None => js_to_json_string(&value),
                    Some(reason) => {
                        issues.push(ScoreIssue {
                            field: key,
                            message: format!("Invalid input: expected object, received {reason}"),
                        });
                        None
                    }
                },
                Some(value) => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: format!(
                            "Invalid input: expected object, received {}",
                            value.type_name()
                        ),
                    });
                    None
                }
                None => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: "Invalid input: expected object, received undefined".to_string(),
                    });
                    None
                }
            }
        };
    let mut scorer_json = required_record(&mut score, "scorer", &mut issues);
    let entity_json = required_record(&mut score, "entity", &mut issues);
    let optional_record =
        |score: &mut JsObject, key: &'static str, issues: &mut Vec<ScoreIssue>| -> Option<String> {
            match score.take(key) {
                None => None,
                Some(JsValue::Null) => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: "Invalid input: expected object, received null".to_string(),
                    });
                    None
                }
                Some(value @ JsValue::Object(_)) => match validate_json_value(&value) {
                    None => js_to_json_string(&value),
                    Some(reason) => {
                        issues.push(ScoreIssue {
                            field: key,
                            message: format!("Invalid input: expected object, received {reason}"),
                        });
                        None
                    }
                },
                Some(value) => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: format!(
                            "Invalid input: expected object, received {}",
                            value.type_name()
                        ),
                    });
                    None
                }
            }
        };
    let additional_context = optional_record(&mut score, "additionalContext", &mut issues);
    let request_context = optional_record(&mut score, "requestContext", &mut issues);
    let extract_step_result = optional_record(&mut score, "extractStepResult", &mut issues);
    let analyze_step_result = optional_record(&mut score, "analyzeStepResult", &mut issues);
    let metadata = optional_record(&mut score, "metadata", &mut issues);
    let preprocess_step_result = optional_record(&mut score, "preprocessStepResult", &mut issues);
    let optional_string =
        |score: &mut JsObject, key: &'static str, issues: &mut Vec<ScoreIssue>| -> Option<String> {
            match score.take(key) {
                None => None,
                Some(JsValue::Null) => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: "Invalid input: expected string, received null".to_string(),
                    });
                    None
                }
                Some(JsValue::String(value)) => match strict_pg_text(&value) {
                    Ok(text) => Some(text),
                    Err(reason) => {
                        issues.push(ScoreIssue {
                            field: key,
                            message: format!("Invalid input: expected string, received {reason}"),
                        });
                        None
                    }
                },
                Some(value) => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: format!(
                            "Invalid input: expected string, received {}",
                            value.type_name()
                        ),
                    });
                    None
                }
            }
        };
    let extract_prompt = optional_string(&mut score, "extractPrompt", &mut issues);
    let analyze_prompt = optional_string(&mut score, "analyzePrompt", &mut issues);
    let mut reason = optional_string(&mut score, "reason", &mut issues);
    let reason_prompt = optional_string(&mut score, "reasonPrompt", &mut issues);
    let preprocess_prompt = optional_string(&mut score, "preprocessPrompt", &mut issues);
    let mut generate_score_prompt = optional_string(&mut score, "generateScorePrompt", &mut issues);
    let generate_reason_prompt = optional_string(&mut score, "generateReasonPrompt", &mut issues);
    let resource_id = optional_string(&mut score, "resourceId", &mut issues);
    let thread_id = optional_string(&mut score, "threadId", &mut issues);
    let trace_id = optional_string(&mut score, "traceId", &mut issues);
    let span_id = optional_string(&mut score, "spanId", &mut issues);
    let nullish_string = |score: &mut JsObject,
                          key: &'static str,
                          issues: &mut Vec<ScoreIssue>|
     -> Option<String> {
        match score.take(key) {
            None | Some(JsValue::Null) => None,
            Some(JsValue::String(value)) => match strict_pg_text(&value) {
                Ok(text) => Some(text),
                Err(reason) => {
                    issues.push(ScoreIssue {
                        field: key,
                        message: format!("Invalid input: expected string|null, received {reason}"),
                    });
                    None
                }
            },
            Some(value) => {
                issues.push(ScoreIssue {
                    field: key,
                    message: format!(
                        "Invalid input: expected string|null, received {}",
                        value.type_name()
                    ),
                });
                None
            }
        }
    };
    let _organization_id = nullish_string(&mut score, "organizationId", &mut issues);
    let project_id = nullish_string(&mut score, "projectId", &mut issues);
    let batch_id = nullish_string(&mut score, "batchId", &mut issues);
    let dataset_id = nullish_string(&mut score, "datasetId", &mut issues);
    let dataset_item_id = nullish_string(&mut score, "datasetItemId", &mut issues);
    let entity_type = match score.take("entityType") {
        None | Some(JsValue::Null) => None,
        Some(JsValue::String(value)) => match strict_pg_text(&value) {
            Ok(text) => {
                if ENTITY_TYPES.iter().any(|t| *t == text) {
                    Some(text)
                } else {
                    issues.push(ScoreIssue {
                        field: "entityType",
                        message: format!(
                            "Invalid option: expected one of {}",
                            ENTITY_TYPES.join("|")
                        ),
                    });
                    None
                }
            }
            Err(reason) => {
                issues.push(ScoreIssue {
                    field: "entityType",
                    message: format!("Invalid input: expected string, received {reason}"),
                });
                None
            }
        },
        Some(_value) => {
            issues.push(ScoreIssue {
                field: "entityType",
                message: format!("Invalid option: expected one of {}", ENTITY_TYPES.join("|")),
            });
            None
        }
    };
    let structured_output = match score.take("structuredOutput") {
        None => None,
        Some(JsValue::Bool(value)) => Some(value),
        Some(value) => {
            issues.push(ScoreIssue {
                field: "structuredOutput",
                message: format!(
                    "Invalid input: expected boolean, received {}",
                    value.type_name()
                ),
            });
            None
        }
    };
    let id = match score.take("id") {
        Some(JsValue::String(value)) => match strict_pg_text(&value) {
            Ok(text) => text,
            Err(reason) => {
                issues.push(ScoreIssue {
                    field: "id",
                    message: format!("Invalid input: expected string, received {reason}"),
                });
                String::new()
            }
        },
        Some(JsValue::Null) => {
            issues.push(ScoreIssue {
                field: "id",
                message: "Invalid input: expected string, received null".to_string(),
            });
            String::new()
        }
        Some(value) => {
            issues.push(ScoreIssue {
                field: "id",
                message: format!(
                    "Invalid input: expected string, received {}",
                    value.type_name()
                ),
            });
            String::new()
        }
        None => uuid::Uuid::new_v4().to_string(),
    };
    let input_json = match score.take("input") {
        Some(value) => match validate_json_value(&value) {
            None => Some(js_to_json_string(&value).unwrap_or_else(|| "null".to_string())),
            Some(reason) => {
                issues.push(ScoreIssue {
                    field: "input",
                    message: format!("Invalid input: expected unknown, received {reason}"),
                });
                None
            }
        },
        None => Some("null".to_string()),
    };
    let output_json = match output_raw {
        Some(value) => match validate_json_value(&value) {
            None => Some(js_to_json_string(&value).unwrap_or_else(|| "null".to_string())),
            Some(reason) => {
                issues.push(ScoreIssue {
                    field: "output",
                    message: format!("Invalid input: expected unknown, received {reason}"),
                });
                None
            }
        },
        None => Some("null".to_string()),
    };
    if !issues.is_empty() {
        let issue_values: Vec<Value> = issues
            .into_iter()
            .map(|issue| json!({"field": issue.field, "message": issue.message}))
            .collect();
        return native_json(
            StatusCode::BAD_REQUEST,
            json!({"error":"Invalid request body","issues":issue_values}),
            headers,
        );
    }
    if super::super::factory_stored_judge_runtime::enabled() {
        match super::super::factory_stored_judge_runtime::hydrate(pool).await {
            Ok(runtime) => {
                super::super::factory_stored_judge_runtime::report_exclusions(&runtime);
                if let Some(handle) = scorer_id
                    .as_deref()
                    .and_then(|id| runtime.lookup(id))
                {
                    match super::super::factory_stored_judge_runtime::evaluate(
                        handle,
                        input_json.as_deref(),
                        output_json.as_deref(),
                        additional_context.as_deref(),
                    )
                    .await
                    {
                        Ok((score, judge_reason)) => {
                            score_value = Some(score);
                            reason = Some(judge_reason);
                            scorer_json = Some(json!({"config": handle.public_config()}).to_string());
                            if generate_score_prompt.is_none() {
                                generate_score_prompt = Some(handle.instructions.clone());
                            }
                        }
                        Err((status, message)) => {
                            return native_json(status, json!({"error": message}), headers);
                        }
                    }
                }
            }
            Err(error) => eprintln!("Stored judge hydration failed: {error}"),
        }
    }
    let now = Utc::now();
    let now_naive = now.naive_utc();
    let sql_base = r#"INSERT INTO public.mastra_scorers ("id","userId","organizationId","scorerId","entityId","entityType","runId","traceId","spanId",scorer,"preprocessStepResult","extractStepResult","analyzeStepResult",score,reason,metadata,"preprocessPrompt","extractPrompt","generateScorePrompt","generateReasonPrompt","analyzePrompt","reasonPrompt",input,output,"additionalContext","requestContext",entity,source,"resourceId","threadId","projectId","batchId","datasetId","datasetItemId","createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10::jsonb,$11::jsonb,$12::jsonb,$13::jsonb,$14,$15,$16::jsonb,$17,$18,$19,$20,$21,$22,$23::jsonb,$24::jsonb,$25::jsonb,$26::jsonb,$27::jsonb,$28,$29,$30,$31,$32,$33,$34,$35,$36,$37,$38)
ON CONFLICT ("id") DO UPDATE SET "userId"=EXCLUDED."userId","organizationId"=EXCLUDED."organizationId","scorerId"=EXCLUDED."scorerId","entityId"=EXCLUDED."entityId","entityType"=EXCLUDED."entityType","runId"=EXCLUDED."runId","traceId"=EXCLUDED."traceId","spanId"=EXCLUDED."spanId",scorer=EXCLUDED.scorer,"preprocessStepResult"=EXCLUDED."preprocessStepResult","extractStepResult"=EXCLUDED."extractStepResult","analyzeStepResult"=EXCLUDED."analyzeStepResult",score=EXCLUDED.score,reason=EXCLUDED.reason,metadata=EXCLUDED.metadata,"preprocessPrompt"=EXCLUDED."preprocessPrompt","extractPrompt"=EXCLUDED."extractPrompt","generateScorePrompt"=EXCLUDED."generateScorePrompt","generateReasonPrompt"=EXCLUDED."generateReasonPrompt","analyzePrompt"=EXCLUDED."analyzePrompt","reasonPrompt"=EXCLUDED."reasonPrompt",input=EXCLUDED.input,output=EXCLUDED.output,"additionalContext"=EXCLUDED."additionalContext","requestContext"=EXCLUDED."requestContext",entity=EXCLUDED.entity,source=EXCLUDED.source,"resourceId"=EXCLUDED."resourceId","threadId"=EXCLUDED."threadId","projectId"=EXCLUDED."projectId","batchId"=EXCLUDED."batchId","datasetId"=EXCLUDED."datasetId","datasetItemId"=EXCLUDED."datasetItemId","createdAt"=EXCLUDED."createdAt","updatedAt"=EXCLUDED."updatedAt","createdAtZ"=EXCLUDED."createdAtZ","updatedAtZ"=EXCLUDED."updatedAtZ"
WHERE mastra_scorers."userId" IS NOT DISTINCT FROM EXCLUDED."userId" AND mastra_scorers."organizationId" IS NOT DISTINCT FROM EXCLUDED."organizationId"
RETURNING 0::bigint AS total"#;
    let sql = format!("{sql_base}, {PROJ_COLS}");
    let row = sqlx::query_as::<_, ScoreRow>(&sql)
        .bind(&id)
        .bind(&auth.user_id)
        .bind(&auth.org_id)
        .bind(&scorer_id)
        .bind(&entity_id)
        .bind(&entity_type)
        .bind(&run_id)
        .bind(&trace_id)
        .bind(&span_id)
        .bind(&scorer_json)
        .bind(&preprocess_step_result)
        .bind(&extract_step_result)
        .bind(&analyze_step_result)
        .bind(&score_value)
        .bind(&reason)
        .bind(&metadata)
        .bind(&preprocess_prompt)
        .bind(&extract_prompt)
        .bind(&generate_score_prompt)
        .bind(&generate_reason_prompt)
        .bind(&analyze_prompt)
        .bind(&reason_prompt)
        .bind(&input_json)
        .bind(&output_json)
        .bind(&additional_context)
        .bind(&request_context)
        .bind(&entity_json)
        .bind(&source)
        .bind(&resource_id)
        .bind(&thread_id)
        .bind(&project_id)
        .bind(&batch_id)
        .bind(&dataset_id)
        .bind(&dataset_item_id)
        .bind(now_naive)
        .bind(now_naive)
        .bind(now)
        .bind(now)
        .fetch_optional(pool)
        .await;
    match row {
        Ok(Some(row)) => {
            let mut response = project_row(&row, &auth.org_id);
            if let Some(value) = structured_output {
                response.insert("structuredOutput".into(), json!(value));
            }
            native_json(StatusCode::OK, json!({"score":response}), headers)
        }
        Ok(None) => native_json(
            StatusCode::CONFLICT,
            json!({"error":"Score ID unavailable"}),
            headers,
        ),
        Err(error) => {
            eprintln!("Native score write failed: {error}");
            internal_error(headers)
        }
    }
}

#[derive(Debug)]
struct ScoreIssue {
    field: &'static str,
    message: String,
}

fn strict_pg_text(units: &[u16]) -> Result<String, &'static str> {
    let text = String::from_utf16(units).map_err(|_| "unpaired surrogate escape")?;
    if text.contains('\0') {
        return Err("null character");
    }
    Ok(text)
}

fn json_pg_issue(units: &[u16]) -> Option<&'static str> {
    match String::from_utf16(units) {
        Err(_) => Some("unpaired surrogate escape"),
        Ok(text) => {
            if text.contains('\0') {
                Some("null character")
            } else {
                None
            }
        }
    }
}

fn validate_json_value(value: &JsValue) -> Option<&'static str> {
    match value {
        JsValue::String(units) => json_pg_issue(units),
        JsValue::Array(items) => items.iter().find_map(validate_json_value),
        JsValue::Object(object) => object
            .entries()
            .iter()
            .find_map(|(key, value)| json_pg_issue(key).or_else(|| validate_json_value(value))),
        JsValue::Null | JsValue::Bool(_) | JsValue::Number(_) => None,
    }
}

fn js_to_json_string(value: &JsValue) -> Option<String> {
    match value {
        JsValue::Null => Some("null".to_string()),
        JsValue::Bool(flag) => Some(flag.to_string()),
        JsValue::Number(number) => {
            serde_json::Number::from_f64(*number).map(|number| number.to_string())
        }
        JsValue::String(units) => String::from_utf16(units)
            .ok()
            .and_then(|text| serde_json::to_string(&text).ok()),
        JsValue::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(js_to_json_string(item)?);
            }
            Some(format!("[{}]", parts.join(",")))
        }
        JsValue::Object(object) => Some(object.to_json()),
    }
}

fn malformed_body(bytes: &[u8], headers: &HeaderMap) -> Response {
    let decoded = String::from_utf8_lossy(bytes);
    let text = decoded.strip_prefix('\u{feff}').unwrap_or(&decoded);
    let message = json_parse_error(text).unwrap_or_default();
    native_json(
        StatusCode::BAD_REQUEST,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":message}]}),
        headers,
    )
}
