use super::*;
use crate::units::{
    factory_intake_registry::registry_snapshot, factory_intake_route_again_arrival,
};

pub(super) async fn opened(
    pool: &PgPool,
    app: Option<&GithubAppAuth>,
    feed: &Feed,
    parsed: &ParsedWebhook,
    installation_id: &str,
    repository_id: &str,
    linked: &[(String, String)],
) -> Result<GithubIngress, OrderError> {
    let payload = &parsed.payload;
    let (Some(repository), Some(sender), Some(issue), Some(installation)) = (
        field_object(payload, "repository"),
        field_object(payload, "sender"),
        field_object(payload, "issue"),
        field_object(payload, "installation"),
    ) else {
        return Ok(GithubIngress::Acknowledged(true));
    };
    let (
        Some(slug),
        Some(repo),
        Some(installation),
        Some(login),
        Some(number),
        Some(title),
        Some(url),
    ) = (
        text(repository, "full_name"),
        repository
            .get("id")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0),
        installation
            .get("id")
            .and_then(Value::as_f64)
            .filter(|id| *id > 0.0),
        text(sender, "login"),
        issue
            .get("number")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0),
        text(issue, "title"),
        text(issue, "html_url"),
    )
    else {
        return Ok(GithubIngress::Acknowledged(true));
    };
    if repo.to_string() != repository_id {
        return Ok(GithubIngress::Acknowledged(true));
    }
    let mut targets = Vec::new();
    for (org, project) in linked {
        let Some(config) = get_config(pool, org, &["github"], true).await? else {
            return Ok(GithubIngress::Acknowledged(true));
        };
        match intake_selects(&config, slug) {
            Some(false) => continue,
            None => return Ok(GithubIngress::Acknowledged(true)),
            Some(true) => {}
        }
        let bound:bool=sqlx::query_scalar("SELECT EXISTS (SELECT FROM intake_source_subscriptions WHERE org_id=$1 AND factory_project_id=$2 AND integration_id='github' AND lower(source_id)=lower($3))").bind(org).bind(project).bind(slug).fetch_one(pool).await?;
        if bound {
            targets.push((org.as_str(), project.as_str()));
        }
    }
    if targets.is_empty() {
        return Ok(GithubIngress::Acknowledged(true));
    }
    targets.sort_unstable();
    targets.dedup();
    let trusted = github_issue_permission(app, installation, slug, login).await;
    let factory = GithubAppIdentity::new(app.map(|app| app.slug.as_str())).matches(login);
    let actor = json!({"type":"github","login":login,"trusted":trusted,"factoryAuthored":factory,"human":text(sender,"type")==Some("User")});
    let identity = format!("{installation_id}:{}", parsed.delivery_id);
    let author = field_object(issue, "user")
        .and_then(|user| text(user, "login"))
        .unwrap_or(login);
    let created_at = text(issue, "created_at");
    let created = created_at
        .filter(|_| trusted)
        .and_then(scarlett_runtime::js_date::parse_js_date);
    let labels: Vec<_> = issue
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().or_else(|| v.get("name").and_then(Value::as_str)))
        .filter(|s| !s.is_empty())
        .collect();
    let assignees: Vec<_> = issue
        .get("assignees")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.get("login").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .collect();
    let mut plans = Vec::with_capacity(targets.len());
    for (org, project) in targets {
        let boards = registry_snapshot(pool, org, project).await?.compile();
        let Some(board) = boards
            .iter()
            .find(|board| board.arrival.id == "work")
            .or_else(|| boards.first())
        else {
            return Ok(GithubIngress::Acknowledged(true));
        };
        let auto_start = if let Some(created) = created {
            let start: chrono::DateTime<Utc> = sqlx::query_scalar(
                "SELECT created_at FROM factory_projects WHERE org_id=$1 AND id=$2::uuid",
            )
            .bind(org)
            .bind(project)
            .fetch_one(pool)
            .await?;
            created > start.timestamp_millis()
        } else {
            false
        };
        let mut decision = json!({"type":"upsertLinkedWorkItem","idempotencyKey":format!("{identity}:issue-intake"),"board":board.arrival.id,"source":"github-issue","sourceKey":format!("github:{repository_id}:issue:{number}"),"title":title,"url":url,"stage":board.arrival.initial_phase,"metadata":{"githubRepositoryId":repo,"githubIssueNumber":number,"author":author,"authorTrusted":trusted,"autoStartCandidate":auto_start,"state":text(issue,"state").unwrap_or("open"),"assignees":assignees,"labels":labels}});
        if let Some(created) = created_at {
            decision["metadata"]["sourceCreatedAt"] = json!(created);
        }
        let Ok(arrival) = factory_intake_route_again_arrival::normalize(decision) else {
            return Ok(GithubIngress::Acknowledged(true));
        };
        let ordered = uses_intake_order(pool, org, project).await?;
        let Some(resolution) = resolve_for(pool, org, project, arrival.value(), ordered).await?
        else {
            return Ok(GithubIngress::Acknowledged(true));
        };
        if matches!(&resolution,Resolution::Placed(site) if !site.cold) {
            return Ok(GithubIngress::Acknowledged(true));
        }
        plans.push(IntakePlan {
            org,
            project,
            decision: arrival.value().clone(),
            proposal: None,
            resolution,
            evaluator: if ordered {
                "intake-order"
            } else {
                "route-list"
            },
        });
    }
    if apply_intake(pool, feed, &identity, &actor, &plans).await? {
        Ok(GithubIngress::Acknowledged(true))
    } else {
        Ok(GithubIngress::Acknowledged(false))
    }
}

async fn github_issue_permission(
    app: Option<&GithubAppAuth>,
    installation_id: f64,
    repository: &str,
    login: &str,
) -> bool {
    let Some(app) = app else {
        return false;
    };
    tokio::time::timeout(
        PERMISSION_CHECK_TIMEOUT,
        app.collaborator_permission(installation_id, repository, login),
    )
    .await
    .ok()
    .flatten()
    .is_some_and(|permission| ["admin", "write"].contains(&permission.as_str()))
}
