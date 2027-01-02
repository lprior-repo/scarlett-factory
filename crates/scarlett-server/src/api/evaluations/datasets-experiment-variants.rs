use std::path::Path;

use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use super::native_json;

pub(super) async fn admit(value: &mut Value, project: &str, headers: &HeaderMap) -> Result<(), Response> {
    if value.pointer("/grouping/variantId").is_none() {
        return Ok(());
    }
    let path = std::env::var_os(scarlett_runtime::goals::GOALS_FILE_ENV);
    admit_with_path(value, project, path.as_deref().map(Path::new), headers).await
}

async fn admit_with_path(value: &mut Value, project: &str, path: Option<&Path>, headers: &HeaderMap) -> Result<(), Response> {
    let Some(goal_id) = value.pointer("/grouping/goalId").and_then(Value::as_str) else {
        return Err(native_json(StatusCode::BAD_REQUEST, json!({"error":"A variant requires grouping.goalId"}), headers));
    };
    let Some(path) = path else {
        return Err(native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"Goals are not configured"}), headers));
    };
    let allowed = scarlett_runtime::goals::variant_allowed(path, project, goal_id).await.map_err(|_| {
        native_json(StatusCode::SERVICE_UNAVAILABLE, json!({"error":"Goals are unavailable"}), headers)
    })?;
    if !allowed {
        return Err(native_json(StatusCode::FORBIDDEN, json!({"error":"Goal does not permit variants"}), headers));
    }
    let goal_id = goal_id.to_owned();
    let Some(object) = value.as_object_mut() else {
        return Err(native_json(StatusCode::BAD_REQUEST, json!({"error":"Invalid request body"}), headers));
    };
    let provenance = object.entry("provenance").or_insert_with(|| json!({}));
    let Some(provenance) = provenance.as_object_mut() else {
        return Err(native_json(StatusCode::BAD_REQUEST, json!({"error":"Variant provenance must be an object"}), headers));
    };
    provenance.insert("goalId".to_owned(), Value::String(goal_id));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn variant_admission_uses_project_goal_policy_and_records_goal() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("goals.json");
        let goal = |id: &str, project: &str, domain: &str, uncertain: bool| json!({
            "id":id,"factory_project_id":project,"domain":domain,"uncertain":uncertain,
            "title":"Goal","since":"2027-01-01T00:00:00Z",
            "key_results":[{"id":format!("{id}-result"),"metric":"run_success","target_percent":90}]
        });
        std::fs::write(&path, serde_json::to_vec(&json!({"objectives":[
            goal("incubating", "p1", "incubation", false),
            goal("uncertain", "p1", "core", true),
            goal("certain", "p1", "core", false),
            goal("foreign", "p2", "core", true)
        ]}))?)?;
        let headers = HeaderMap::new();
        for id in ["incubating", "uncertain"] {
            let mut body = json!({"grouping":{"variantId":"v1","goalId":id},"provenance":{"source":"review"}});
            assert!(admit_with_path(&mut body, "p1", Some(&path), &headers).await.is_ok());
            assert_eq!(body["provenance"], json!({"source":"review","goalId":id}));
        }
        for id in ["certain", "foreign", "missing"] {
            let mut body = json!({"grouping":{"variantId":"v1","goalId":id}});
            let result = admit_with_path(&mut body, "p1", Some(&path), &headers).await;
            assert_eq!(result.err().map(|response| response.status()), Some(StatusCode::FORBIDDEN));
        }
        let mut body = json!({"grouping":{"variantId":"v1"}});
        let result = admit_with_path(&mut body, "p1", Some(&path), &headers).await;
        assert_eq!(result.err().map(|response| response.status()), Some(StatusCode::BAD_REQUEST));
        Ok(())
    }
}
