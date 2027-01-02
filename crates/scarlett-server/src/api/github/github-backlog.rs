use super::*;

const NEXT: &str = r#"SELECT r.id::text, i.external_id, r.external_id, r.slug
 FROM source_control_installations i
 JOIN source_control_repositories r ON r.installation_id=i.id::text
 JOIN factory_project_repositories pr ON pr.repository_id=r.id::text
 JOIN factory_project_source_control_connections c ON c.id::text=pr.connection_id
   AND c.integration_id=i.integration_id AND c.installation_id=i.id::text
 JOIN projects p ON p.id::text=c.factory_project_id AND p.org_id=i.org_id
 JOIN intake_source_subscriptions s ON s.org_id=p.org_id AND s.factory_project_id=p.id::text
   AND s.integration_id=i.integration_id AND lower(s.source_id)=lower(r.slug)
 WHERE i.org_id='local' AND i.integration_id='github' AND r.id::text >= $1
 ORDER BY r.id::text LIMIT 1"#;

#[derive(Default)]
struct Cursor {
    repository: String,
    page: u32,
}

fn event(issue: Value, installation: u64, repository: u64, slug: &str) -> Option<ParsedWebhook> {
    if issue.get("pull_request").is_some() || issue["state"] != "open" {
        return None;
    }
    let number = issue.get("number")?.as_u64()?;
    let mut payload = Map::new();
    payload.insert("action".into(), json!("opened"));
    payload.insert(
        "repository".into(),
        json!({"id":repository,"full_name":slug}),
    );
    payload.insert("installation".into(), json!({"id":installation}));
    payload.insert("sender".into(), issue.get("user")?.clone());
    payload.insert("issue".into(), issue);
    Some(ParsedWebhook {
        event: "issues".into(),
        delivery_id: format!("backlog:{repository}:{number}"),
        payload,
    })
}

async fn page(
    storage: &ProjectReads,
    feed: &Feed,
    cursor: &mut Cursor,
) -> Result<u64, Box<dyn std::error::Error + Send + Sync>> {
    let pool = &storage.pool;
    let Some((key, installation, repository, slug)) =
        sqlx::query_as::<_, (String, String, String, String)>(NEXT)
            .bind(&cursor.repository)
            .fetch_optional(pool)
            .await?
    else {
        *cursor = Cursor::default();
        return Ok(0);
    };
    let page = if key == cursor.repository {
        cursor.page.max(1)
    } else {
        1
    };
    // Advance on failure too so an inaccessible installation cannot starve the others.
    cursor.repository = format!("{key}~");
    cursor.page = 1;
    let Some(config) = get_config(pool, "local", &["github"], true).await? else {
        return Ok(0);
    };
    if intake_selects(&config, &slug) != Some(true) {
        return Ok(0);
    }
    let iid = installation.parse::<u64>()?;
    let rid = repository.parse::<u64>()?;
    if !(1..=9_007_199_254_740_991).contains(&iid) || rid == 0 {
        return Err("invalid GitHub source identity".into());
    }
    let path = format!(
        "/repositories/{rid}/issues?state=open&sort=created&direction=asc&per_page=30&page={page}"
    );
    let mut response = storage
        .github_get("local", iid as f64, &path)
        .await
        .ok_or("GitHub issue listing failed")?
        .error_for_status()?;
    let mut data = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if chunk.len() > (8 * 1024 * 1024usize).saturating_sub(data.len()) {
            return Err("GitHub issue page too large".into());
        }
        data.extend_from_slice(&chunk);
    }
    let issues: Vec<Value> = serde_json::from_slice(&data)?;
    let more = issues.len() == 30;
    let mut linked =
        linked_projects(pool, "github", Some(&installation), &repository, None).await?;
    linked.retain(|(org, _)| org == "local");
    let mut count = 0;
    for issue in issues {
        let Some(parsed) = event(issue, iid, rid, &slug) else {
            continue;
        };
        if let GithubIngress::Acknowledged(false) = github_issues::opened(
            pool,
            storage.github_app.as_deref(),
            feed,
            &parsed,
            &installation,
            &repository,
            &linked,
        )
        .await?
        {
            count += 1;
        }
    }
    if more {
        cursor.repository = key;
        cursor.page = page.checked_add(1).ok_or("GitHub page overflow")?;
    }
    Ok(count)
}

pub(crate) async fn run(
    storage: ProjectReads,
    feed: Arc<Feed>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> u64 {
    let mut cursor = Cursor::default();
    let mut count = 0u64;
    let mut interval = tokio::time::interval(Duration::from_secs(30));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            biased;
            _ = stop.wait_for(|stopped| *stopped) => return count,
            result = async {interval.tick().await; page(&storage,&feed,&mut cursor).await} => match result {
                Ok(n) => count = count.saturating_add(n),
                Err(error) => tracing::warn!(%error,"GitHub backlog page failed"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn github_backlog_preserves_actor_and_skips_pull_requests_and_closed_issues() {
        let mut issue = json!({"number":4,"state":"open","user":{"login":"alice"}});
        let parsed = event(issue.clone(), 2, 3, "org/repo").unwrap();
        assert_eq!(parsed.payload["sender"]["login"], "alice");
        assert_eq!(parsed.delivery_id, "backlog:3:4");
        issue["state"] = json!("closed");
        assert!(event(issue.clone(), 2, 3, "org/repo").is_none());
        issue["state"] = json!("open");
        issue["pull_request"] = json!({});
        assert!(event(issue, 2, 3, "org/repo").is_none());
    }
}
