use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::{Connection as _, PgPool};

use super::factory_js_text::json_type as received;
use super::factory_scarlett_api_observability::DOMAIN_UNAVAILABLE;
use super::observability_scope::ObservabilityScope;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Score,
    Feedback,
}

impl Kind {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Score => "score",
            Self::Feedback => "feedback",
        }
    }

    fn ids_field(self) -> &'static str {
        match self {
            Self::Score => "scoreIds",
            Self::Feedback => "feedbackIds",
        }
    }
}

const MAX_IDS: usize = 1_000;
const DELETE_SQL: &str = "DELETE FROM public.scarlett_observability_events
     WHERE kind = $2
       AND id = ANY($1::text[])
       AND ($3::text IS NULL OR payload->>'organizationId' = $3)
       AND ($4::text IS NULL OR payload->>'resourceId' = $4)
       AND COALESCE(payload->>'userId', 'local') = $5";
const SET_DEADLINE: &str = "SET LOCAL statement_timeout = '4s'";
const QUERY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5);

struct DeleteArgs {
    ids: Vec<String>,
    organization_id: Option<String>,
    resource_id: Option<String>,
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

fn validate(body: Option<Value>, kind: Kind) -> Result<DeleteArgs, (StatusCode, Value)> {
    let ids_field = kind.ids_field();
    let Some(Value::Object(mut object)) = body else {
        return Err(issue_response(vec![(
            "root".to_owned(),
            format!(
                "Invalid input: expected object, received {}",
                received(body.as_ref())
            ),
        )]));
    };
    let raw_ids = object.remove(ids_field);
    let Some(Value::Array(ids)) = raw_ids else {
        return Err(issue_response(vec![(
            ids_field.to_owned(),
            format!(
                "Invalid input: expected array, received {}",
                received(raw_ids.as_ref())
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
    for (index, id) in ids.into_iter().enumerate() {
        if let Value::String(id) = id {
            parsed_ids.push(id);
        } else {
            issues.push((
                format!("{ids_field}.{index}"),
                format!(
                    "Invalid input: expected string, received {}",
                    received(Some(&id))
                ),
            ));
        }
    }
    let organization_id = optional_string(&mut object, "organizationId", &mut issues);
    let resource_id = optional_string(&mut object, "resourceId", &mut issues);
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
    object: &mut serde_json::Map<String, Value>,
    field: &str,
    issues: &mut Vec<(String, String)>,
) -> Option<String> {
    match object.remove(field) {
        None => None,
        Some(Value::String(value)) => Some(value),
        Some(value) => {
            issues.push((
                field.to_owned(),
                format!(
                    "Invalid input: expected string, received {}",
                    received(Some(&value))
                ),
            ));
            None
        }
    }
}

async fn delete(
    pool: &PgPool,
    scope: &ObservabilityScope,
    args: &DeleteArgs,
    kind: Kind,
) -> Result<(), String> {
    let mut connection = pool.acquire().await.map_err(|error| error.to_string())?;
    connection.close_on_drop();
    let mut transaction = connection
        .begin()
        .await
        .map_err(|error| error.to_string())?;
    sqlx::query(SET_DEADLINE)
        .execute(&mut *transaction)
        .await
        .map_err(|error| error.to_string())?;
    sqlx::query(&format!("{DELETE_SQL} AND {}", scope.event_predicate("")))
        .bind(&args.ids)
        .bind(kind.name())
        .bind(args.organization_id.as_deref())
        .bind(args.resource_id.as_deref())
        .bind(scope.user_id())
        .execute(&mut *transaction)
        .await
        .map_err(|error| error.to_string())?;
    transaction
        .commit()
        .await
        .map_err(|error| error.to_string())
}

pub(super) async fn handle(
    pool: &PgPool,
    body: Option<Value>,
    scope: Option<&ObservabilityScope>,
    kind: Kind,
) -> Result<(StatusCode, Value), String> {
    let args = match validate(body, kind) {
        Ok(args) => args,
        Err(response) => return Ok(response),
    };
    let Some(scope) = scope else {
        return Ok((
            StatusCode::NOT_IMPLEMENTED,
            json!({"error": DOMAIN_UNAVAILABLE}),
        ));
    };
    if args.ids.is_empty() {
        return Ok((StatusCode::OK, json!({"success": true})));
    }
    tokio::time::timeout(QUERY_DEADLINE, delete(pool, scope, &args, kind))
        .await
        .map_err(|_| "observability signal delete deadline elapsed".to_owned())??;
    Ok((StatusCode::OK, json!({"success": true})))
}

#[cfg(test)]
#[path = "factory-observability-signal-delete-tests.rs"]
mod tests;
