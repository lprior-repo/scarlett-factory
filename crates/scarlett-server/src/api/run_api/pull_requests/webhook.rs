use super::*;
use axum::{body::Bytes, http::HeaderMap};
use ring::hmac;
use serde::Deserialize;

#[derive(Deserialize)]
struct Identity { id: u64 }

#[derive(Deserialize)]
struct Event { installation: Identity, repository: Identity, pull_request: Option<serde_json::Value> }

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

pub(super) async fn receive(Extension(projects): Extension<ProjectReads>, headers: HeaderMap, body: Bytes) -> StatusCode {
    let secret = &projects.github_webhook_secret;
    let mut signature = [0; 32];
    let Some(digest) = single(&headers, "x-hub-signature-256").and_then(|s| s.strip_prefix("sha256=")) else {
        return StatusCode::UNAUTHORIZED;
    };
    if secret.trim().is_empty() || hex::decode_to_slice(digest, &mut signature).is_err()
        || hmac::verify(&hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()), &body, &signature).is_err() {
        return StatusCode::UNAUTHORIZED;
    }
    let Some(delivery) = single(&headers, "x-github-delivery").filter(|s| !s.trim().is_empty() && s.len() <= 128) else {
        return StatusCode::BAD_REQUEST;
    };
    let Ok(event) = serde_json::from_slice::<Event>(&body) else { return StatusCode::BAD_REQUEST; };
    if event.installation.id == 0 || event.repository.id == 0 { return StatusCode::BAD_REQUEST; }
    let mut number = None;
    let mut updated = None;
    if let Some(pull) = &event.pull_request {
        number = pull["number"].as_i64().filter(|n| *n > 0);
        updated = pull["updated_at"].as_str().and_then(|s| s.parse::<chrono::DateTime<chrono::Utc>>().ok());
        if number.is_none() || updated.is_none() || !matches!(pull["state"].as_str(), Some("open" | "closed"))
            || pull.pointer("/base/repo/id").is_some_and(|id| id.as_u64() != Some(event.repository.id)) {
            return StatusCode::BAD_REQUEST;
        }
    }
    let result = sqlx::query(
        "WITH targets AS (
           SELECT DISTINCT p.org_id,p.id::text AS project_id,lower(r.slug) AS slug FROM source_control_installations i
           JOIN source_control_repositories r ON r.installation_id=i.id::text AND r.external_id=$2
           JOIN factory_project_source_control_connections c ON c.installation_id=i.id::text AND c.integration_id='github'
           JOIN factory_project_repositories pr ON pr.connection_id=c.id::text AND pr.repository_id=r.id::text
           JOIN projects p ON p.id::text=c.factory_project_id AND p.org_id=i.org_id
           WHERE i.integration_id='github' AND i.external_id=$1 LIMIT 257
         ), stored AS (
           INSERT INTO public.scarlett_api_github_webhook_deliveries
              (org_id,project_id,delivery_id,repository_slug,pull_number,pull_updated_at,pull_payload)
           SELECT org_id,project_id,$3,slug,$4,$5,$6 FROM targets WHERE (SELECT count(*) FROM targets)<=256
           ON CONFLICT DO NOTHING RETURNING 1
         ) SELECT count(*) FROM targets",
    ).bind(event.installation.id.to_string()).bind(event.repository.id.to_string()).bind(delivery)
        .bind(number).bind(updated).bind(&event.pull_request)
        .fetch_one(&projects.pool).await;
    match result.and_then(|row| sqlx::Row::try_get::<i64,_>(&row,0)) {
        Ok(0..=256) => StatusCode::OK,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    }
}
