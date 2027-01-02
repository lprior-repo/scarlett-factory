use std::{io, path::Path};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

use super::{mutations, resolve_in};
use crate::units::contract::agent_api::stored_scope::StoredScope;

const MAX_FILES: usize = 128;
const MAX_BYTES: u64 = 1_048_576;

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Definition {
    organization_id: String,
    project_id: Uuid,
    user_id: String,
    agent: Value,
}

pub(crate) async fn load(pool: &PgPool, directory: &Path) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    if !directory.is_absolute() {
        return Err(io::Error::other("Agent directory must be absolute").into());
    }
    let mut entries = tokio::fs::read_dir(directory).await?;
    let mut paths = Vec::new();
    let mut count = 0usize;
    while let Some(entry) = entries.next_entry().await? {
        count += 1;
        if count > MAX_FILES { return Err(io::Error::other("Agent directory exceeds file limit").into()); }
        if entry.path().extension().is_none_or(|extension| extension != "json") { continue; }
        if !entry.file_type().await?.is_file() { return Err(io::Error::other("Agent definition must be a regular file").into()); }
        paths.push(entry.path());
    }
    paths.sort();
    for path in paths {
        let file = tokio::fs::File::open(path).await?;
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1).read_to_end(&mut bytes).await?;
        if bytes.len() as u64 > MAX_BYTES { return Err(io::Error::other("Agent definition exceeds size limit").into()); }
        let definition: Definition = serde_json::from_slice(&bytes)?;
        if definition.organization_id.trim().is_empty() || definition.user_id.trim().is_empty() {
            return Err(io::Error::other("Agent definition requires organization and user").into());
        }
        let scope = StoredScope::new(definition.organization_id, definition.project_id, definition.user_id);
        let id = definition.agent["id"].as_str().filter(|id| !id.is_empty()).ok_or_else(|| io::Error::other("Agent definition requires an explicit id"))?;
        let existing = resolve_in(pool, &scope, id, "published", None).await?;
        if let Some(existing) = existing {
            if existing["authorId"].as_str() != Some(scope.user_id()) {
                return Err(io::Error::other("Agent definition conflicts with another owner").into());
            }
            continue;
        }
        let response = mutations::create_from_body(pool, &scope, "local", &definition.agent, &HeaderMap::new()).await;
        if !response.status().is_success() {
            return Err(io::Error::other(format!("Agent definition rejected with status {}", response.status())).into());
        }
    }
    Ok(())
}
