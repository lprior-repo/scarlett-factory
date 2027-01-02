use super::{
    Request, Response, StatusCode, Value, json, native_json, route_gate_failure,
    snapshot_unavailable,
};

pub(in crate::units) async fn list_agent_providers(request: Request) -> Response {
    if let Some(response) = route_gate_failure(&request) {
        return response;
    }
    let Some(providers_response) = provider_listing() else {
        return snapshot_unavailable(&request);
    };
    native_json(StatusCode::OK, providers_response, request.headers())
}

pub(in crate::units) fn provider_listing() -> Option<Value> {
    let providers = scarlett_core::catalog::providers()?;
    if matches!(
        std::env::var("AUTO_BLOCK_EXTERNAL_PROVIDERS").as_deref(),
        Ok("true" | "1")
    ) {
        return Some(json!({"providers": []}));
    }
    let providers = providers
        .iter()
        .map(|(id, provider)| provider_listing_entry(id, provider))
        .collect::<Vec<_>>();
    Some(json!({"providers": providers}))
}

fn provider_listing_entry(id: &str, provider: &Value) -> Value {
    let mut entry = serde_json::Map::new();
    entry.insert("id".to_owned(), json!(id));
    if let Some(name) = provider.get("name") {
        entry.insert("name".to_owned(), name.clone());
    }
    let name = provider
        .get("name")
        .and_then(Value::as_str)
        .map_or("", |name| name);
    let label = provider
        .get("label")
        .and_then(Value::as_str)
        .filter(|label| !label.is_empty())
        .map_or(name, |label| label);
    entry.insert("label".to_owned(), json!(label));
    let description = provider
        .get("description")
        .and_then(Value::as_str)
        .filter(|description| !description.is_empty())
        .map_or("", |description| description);
    entry.insert("description".to_owned(), json!(description));
    if let Some(env_var) = provider.get("apiKeyEnvVar") {
        entry.insert("envVar".to_owned(), env_var.clone());
    }
    entry.insert(
        "connected".to_owned(),
        json!(provider_env_is_configured(provider.get("apiKeyEnvVar"))),
    );
    for field in ["docUrl", "models", "modelReleaseDates"] {
        if let Some(value) = provider.get(field) {
            entry.insert(field.to_owned(), value.clone());
        }
    }
    Value::Object(entry)
}

fn provider_env_is_configured(env_vars: Option<&Value>) -> bool {
    let Some(env_vars) = env_vars else {
        return false;
    };
    let names = env_vars
        .as_array()
        .map_or_else(|| vec![env_vars], |values| values.iter().collect());
    names.into_iter().all(|name| {
        name.as_str()
            .and_then(std::env::var_os)
            .is_some_and(|value| !value.is_empty())
    })
}
