use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection as _, PgPool};

const DOMAIN_UNAVAILABLE: &str = "Observability storage domain is not available";
const MAX_IDS: usize = 1_000;
const DELETE_SQL: &str = "DELETE FROM public.scarlett_observability_events
     WHERE kind = $2
       AND id = ANY($1::text[])
       AND COALESCE(payload->>'organizationId', 'local') = 'local'
       AND COALESCE(payload->>'userId', 'local') = 'local'
       AND ($3::text IS NULL OR payload->>'organizationId' = $3)
       AND ($4::text IS NULL OR payload->>'resourceId' = $4)";
const SET_DEADLINE: &str = "SET LOCAL statement_timeout = '4s'";
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

struct DeleteArgs {
    ids: Vec<String>,
    organization_id: Option<String>,
    resource_id: Option<String>,
}

fn json_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn received(value: Option<&Value>) -> &'static str {
    value.map_or("undefined", json_type_name)
}

fn issue_response(issues: Vec<(String, String)>) -> (StatusCode, Value) {
    (
        StatusCode::BAD_REQUEST,
        json!({
            "error": "Invalid request body",
            "issues": issues.into_iter()
                .map(|(field, message)| json!({"field": field, "message": message}))
                .collect::<Vec<_>>()
        }),
    )
}

fn validate(body: Option<Value>, kind: &str) -> Result<DeleteArgs, (StatusCode, Value)> {
    let ids_field = match kind {
        "score" => "scoreIds",
        "feedback" => "feedbackIds",
        _ => {
            return Err(issue_response(vec![(
                "kind".to_owned(),
                "Invalid observability signal kind".to_owned(),
            )]));
        }
    };
    let Some(Value::Object(object)) = body.as_ref() else {
        return Err(issue_response(vec![(
            "root".to_owned(),
            format!(
                "Invalid input: expected object, received {}",
                received(body.as_ref())
            ),
        )]));
    };
    let Some(Value::Array(ids)) = object.get(ids_field) else {
        return Err(issue_response(vec![(
            ids_field.to_owned(),
            format!(
                "Invalid input: expected array, received {}",
                received(object.get(ids_field))
            ),
        )]));
    };
    if ids.len() > MAX_IDS {
        return Err(issue_response(vec![(
            ids_field.to_owned(),
            format!("Too big: expected array to have <={MAX_IDS} items"),
        )]));
    }
    let mut parsed_ids = Vec::with_capacity(ids.len());
    let mut issues = Vec::new();
    for (index, id) in ids.iter().take(MAX_IDS).enumerate() {
        if let Value::String(id) = id {
            parsed_ids.push(id.clone());
        } else {
            issues.push((
                format!("{ids_field}.{index}"),
                format!(
                    "Invalid input: expected string, received {}",
                    json_type_name(id)
                ),
            ));
        }
    }
    let organization_id = optional_string(object, "organizationId", &mut issues);
    let resource_id = optional_string(object, "resourceId", &mut issues);
    if issues.is_empty() {
        Ok(DeleteArgs {
            ids: parsed_ids,
            organization_id,
            resource_id,
        })
    } else {
        Err(issue_response(issues))
    }
}

fn optional_string(
    object: &serde_json::Map<String, Value>,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<String> {
    match object.get(field) {
        None => None,
        Some(Value::String(value)) => Some(value.clone()),
        Some(value) => {
            issues.push((
                field.to_owned(),
                format!(
                    "Invalid input: expected string, received {}",
                    json_type_name(value)
                ),
            ));
            None
        }
    }
}

async fn delete(pool: &PgPool, args: &DeleteArgs, kind: &str) -> Result<(), String> {
    if args.ids.is_empty() {
        return Ok(());
    }
    let mut connection = pool.acquire().await.map_err(|error| error.to_string())?;
    connection.close_on_drop();
    let mut transaction = connection.begin().await.map_err(|error| error.to_string())?;
    sqlx::query(SET_DEADLINE)
        .execute(&mut *transaction)
        .await
        .map_err(|error| error.to_string())?;
    sqlx::query(DELETE_SQL)
        .bind(&args.ids)
        .bind(kind)
        .bind(args.organization_id.as_deref())
        .bind(args.resource_id.as_deref())
        .execute(&mut *transaction)
        .await
        .map_err(|error| error.to_string())?;
    transaction.commit().await.map_err(|error| error.to_string())
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    local: bool,
    kind: &str,
) -> Result<(StatusCode, Value), String> {
    let args = match validate(body, kind) {
        Ok(args) => args,
        Err(response) => return Ok(response),
    };
    if !local {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    }
    if args.ids.is_empty() {
        return Ok((StatusCode::OK, json!({"success": true})));
    }
    tokio::time::timeout(QUERY_DEADLINE, delete(pool, &args, kind))
        .await
        .map_err(|_| "observability signal delete deadline elapsed".to_owned())??;
    Ok((StatusCode::OK, json!({"success": true})))
}

#[cfg(test)]
#[path = "factory-observability-signal-delete-tests.rs"]
mod tests;
