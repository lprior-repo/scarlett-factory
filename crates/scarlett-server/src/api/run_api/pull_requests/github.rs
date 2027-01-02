use super::*;
use scarlett_runtime::run_api::github::{PullRequestDetails, RepositoryDetails};
use scarlett_runtime::run_api::pull_requests::GithubRepoResponse;
use serde_json::Value;

pub(super) fn valid_slug(owner: &str, name: &str) -> bool {
    [(owner, 39), (name, 100)].into_iter().all(|(part, max)| {
        !matches!(part, "" | "." | "..") && part.len() <= max && part.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
        })
    })
}

#[derive(Clone, Copy)]
enum Failure { Missing, Disabled, Upstream, Storage }

async fn fetch(projects: &ProjectReads, scope: &ProjectScope, owner: &str, name: &str, number: Option<u64>) -> Result<Value, Failure> {
    let installation = installation(projects, scope, owner, name).await?;
    let slug = format!("{owner}/{name}");
    let path = match number {
        Some(number) => format!("/repos/{slug}/pulls/{number}"),
        None => format!("/repos/{slug}"),
    };
    let response = projects.github_get(scope.org_id(), installation as f64, &path).await.ok_or(Failure::Upstream)?;
    decode(response).await
}

async fn installation(projects: &ProjectReads, scope: &ProjectScope, owner: &str, name: &str) -> Result<u64, Failure> {
    if !valid_slug(owner, name) { return Err(Failure::Missing); }
    if projects.github_token.is_none() && projects.github_app.is_none()
        && crate::units::github_pat::stored_token(projects, scope.org_id(), false).await.map_err(|_| Failure::Storage)?.is_none()
    { return Err(Failure::Disabled); }
    let slug = format!("{owner}/{name}");
    let external = sqlx::query_scalar::<_, String>(
        "SELECT i.external_id FROM projects p
         JOIN factory_project_source_control_connections c ON c.factory_project_id=p.id::text AND c.integration_id='github'
         JOIN source_control_installations i ON i.id::text=c.installation_id AND i.org_id=p.org_id AND i.integration_id='github'
         JOIN factory_project_repositories pr ON pr.connection_id=c.id::text
         JOIN source_control_repositories r ON r.id::text=pr.repository_id AND r.installation_id=i.id::text
         WHERE p.org_id=$1 AND p.id=$2 AND lower(r.slug)=lower($3) AND octet_length(i.external_id)<=16
         ORDER BY i.id LIMIT 1",
    ).bind(scope.org_id()).bind(scope.project_id()).bind(&slug)
        .fetch_optional(&projects.pool).await.map_err(|_| Failure::Storage)?.ok_or(Failure::Missing)?;
    let installation = external.parse::<u64>().ok().filter(|n| (1..=9_007_199_254_740_991).contains(n)).ok_or(Failure::Storage)?;
    Ok(installation)
}

pub(super) async fn access(projects: &ProjectReads, scope: &ProjectScope, slug: &str) -> Result<u64, ApiError> {
    let (owner, repo) = slug.split_once('/').ok_or_else(ApiError::forbidden)?;
    installation(projects, scope, owner, repo).await.map_err(|error| match error {
        Failure::Missing => ApiError::forbidden(),
        Failure::Storage => internal("installation"),
        _ => unavailable(),
    })
}

pub(super) fn unavailable() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "GitHub integration unavailable.")
}

async fn decode(mut response: rig_reqwest::reqwest::Response) -> Result<Value, Failure> {
    match response.status() {
        StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => return Err(Failure::Missing),
        StatusCode::UNAUTHORIZED => return Err(Failure::Disabled),
        StatusCode::OK => (),
        _ => return Err(Failure::Upstream),
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Upstream)? {
        if chunk.len() > 1_048_576 - bytes.len() { return Err(Failure::Upstream); }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::Upstream)
}

pub(super) async fn details(projects: &ProjectReads, scope: &ProjectScope, link: &PullRequestLink) -> Result<PullRequestDetails, &'static str> {
    let slug = format!("{}/{}", link.owner, link.repo);
    let installation = installation(projects, scope, &link.owner, &link.repo).await.map_err(|failure| match failure {
        Failure::Disabled => "integration_unavailable",
        Failure::Missing => "not_found",
        _ => "fetch_failed",
    })?;
    let path = format!("/repos/{slug}/pulls/{}", link.number);
    let live = match projects.github_get(scope.org_id(), installation as f64, &path).await {
        Some(response) => decode(response).await,
        None => Err(Failure::Upstream),
    };
    let cached = sqlx::query_scalar::<_, Value>(
        "SELECT pull_payload FROM public.scarlett_api_github_webhook_deliveries
         WHERE org_id=$1 AND project_id=$2 AND repository_slug=lower($3) AND pull_number=$4
         ORDER BY pull_updated_at DESC,received_at DESC LIMIT 1",
    ).bind(scope.org_id()).bind(scope.project_id().to_string()).bind(slug)
        .bind(i64::try_from(link.number).map_err(|_| "fetch_failed")?)
        .fetch_optional(&projects.pool).await.map_err(|_| "fetch_failed")?;
    match live {
        Ok(mut wire) => {
            if let Some(event) = cached.filter(|event| event["updated_at"].as_str() >= wire["updated_at"].as_str()) {
                for key in ["state", "merged", "merged_at", "draft", "updated_at", "title", "body"] {
                    if let Some(value) = event.get(key) { wire[key] = value.clone(); }
                }
            }
            parse_details(wire)
        }
        Err(Failure::Missing) => Err("not_found"),
        Err(Failure::Disabled) => Err("integration_unavailable"),
        Err(_) => parse_details(cached.ok_or("fetch_failed")?),
    }
}

pub(super) fn parse_details(mut wire: Value) -> Result<PullRequestDetails, &'static str> {
    let object = wire.as_object_mut().ok_or("fetch_failed")?;
    let user = object.remove("user").ok_or("fetch_failed")?;
    object.insert("author".into(), user);
    if let Some(sha) = object.get("head").and_then(|head| head.get("sha")).cloned() {
        object.insert("head_sha".into(), sha);
    }
    for (key, field) in [("head", "head_branch"), ("base", "base_branch")] {
        let mut branch = object.remove(key).ok_or("fetch_failed")?;
        object.insert(field.into(), branch.get_mut("ref").ok_or("fetch_failed")?.take());
    }
    let created = object.remove("created_at").ok_or("fetch_failed")?;
    let updated = object.remove("updated_at").ok_or("fetch_failed")?;
    object.insert("timestamps".into(), serde_json::json!({"created_at":created,"updated_at":updated}));
    serde_json::from_value(wire).map_err(|_| "fetch_failed")
}

pub(super) async fn repository(
    Extension(projects): Extension<ProjectReads>, Extension(scope): Extension<ProjectScope>,
    Extension(request): Extension<RequestId>, Path((owner, name)): Path<(String, String)>,
) -> Response {
    finish(request, async {
        if !valid_slug(&owner, &name) { return Err(ApiError::bad_request("Invalid GitHub repository.")); }
        let result = fetch(&projects, &scope, &owner, &name, None).await
            .and_then(|value| serde_json::from_value::<RepositoryDetails>(value).map_err(|_| Failure::Upstream));
        let mut repo = GithubRepoResponse { owner, name, accessible: false, default_branch: None, private: None, permissions: None, install_url: None };
        match result {
            Ok(details) => {
                repo.accessible = true;
                repo.default_branch = Some(details.default_branch);
                repo.private = Some(details.private);
                repo.permissions = details.permissions;
            }
            Err(Failure::Missing) => (),
            Err(Failure::Disabled) => return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "GitHub integration unavailable.")),
            Err(Failure::Upstream) => return Err(ApiError::new(StatusCode::BAD_GATEWAY, "GitHub repository lookup failed.")),
            Err(Failure::Storage) => return Err(internal("repository")),
        }
        Ok(Json(repo))
    }.await)
}
