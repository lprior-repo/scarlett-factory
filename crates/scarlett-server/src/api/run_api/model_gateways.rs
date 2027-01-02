use std::collections::BTreeMap;

use axum::{Extension, Json, Router, extract::State, routing::get};
use serde::Serialize;
use serde_json::{Value, json};

use super::models::{ApiError, Caller, ModelsService};

#[derive(Serialize)]
struct Gateway {
    id: &'static str,
    providers: Vec<&'static str>,
    configured: bool,
}

pub(super) fn router(models: ModelsService) -> Router {
    Router::new()
        .route("/api/v1/gateways", get(list))
        .with_state(models)
}

async fn list(
    State(models): State<ModelsService>,
    Extension(caller): Extension<Caller>,
) -> Result<Json<Value>, ApiError> {
    let ready = models.gateway_providers(&caller).await?;
    let mut gateways = BTreeMap::new();
    for (provider, entry) in scarlett_core::catalog::providers().into_iter().flatten() {
        let Some(id) = entry["gateway"]
            .as_str()
            .filter(|source| *source != "models.dev")
        else {
            continue;
        };
        let gateway = gateways.entry(id).or_insert_with(|| Gateway {
            id,
            providers: Vec::new(),
            configured: false,
        });
        gateway.providers.push(provider);
        gateway.configured |= ready.contains(provider.as_str());
    }
    let data = gateways.into_values().map(|mut gateway| {
        gateway.providers.sort_unstable();
        gateway
    }).collect::<Vec<_>>();
    Ok(Json(json!({"data": data})))
}
