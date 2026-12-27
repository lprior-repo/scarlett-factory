use std::collections::HashMap;

use super::*;

/// Repositories linked to a local project that also has a GitLab intake
/// subscription. The subscription's source id is checked in Rust because it
/// is an encoded host and project id.
const NEXT: &str = r#"SELECT r.id::text, i.provider_metadata->>'host', r.external_id, r.slug
 FROM source_control_installations i
 JOIN source_control_repositories r ON r.installation_id=i.id::text
 WHERE i.org_id='local' AND i.integration_id='gitlab' AND i.provider_metadata->>'host' IS NOT NULL
   AND r.id::text COLLATE "C" >= $1
   AND EXISTS (SELECT 1 FROM factory_project_repositories pr
     JOIN factory_project_source_control_connections c ON c.id::text=pr.connection_id
       AND c.integration_id=i.integration_id AND c.installation_id=i.id::text
     JOIN factory_projects p ON p.id::text=c.factory_project_id AND p.org_id=i.org_id
     JOIN intake_source_subscriptions s ON s.org_id=p.org_id AND s.factory_project_id=p.id::text
       AND s.integration_id=i.integration_id
     WHERE pr.repository_id=r.id::text)
 ORDER BY r.id::text COLLATE "C" LIMIT 1"#;

const SUBSCRIBED: &str = "SELECT factory_project_id FROM intake_source_subscriptions
 WHERE org_id='local' AND integration_id='gitlab' AND source_id=$1 AND factory_project_id=ANY($2)";

const STORED_HEADS: &str = "SELECT s.external_id, b.metadata->>'pullRequestHeadSha',
    COALESCE(s.metadata->>'draft', b.metadata->>'draft')
 FROM factory_work_item_sources s
 JOIN factory_board_items b ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id
   AND b.work_item_id=s.work_item_id
 WHERE s.org_id='local' AND s.factory_project_id=ANY($1) AND s.integration_id='gitlab'
   AND s.source_type='pull-request' AND s.external_id=ANY($2)";

const PER_PAGE: usize = 30;

/// How long a merge request that intake ignored is left alone, so it is not
/// looked up again on every poll but still notices changed settings.
const REPEAT: Duration = Duration::from_secs(600);

type PollResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Default)]
struct Cursor {
    repository: String,
    page: u32,
    handled: HashMap<String, tokio::time::Instant>,
}

fn opened(mr: &Value, host: &str, project: u64, slug: &str) -> Option<ParsedGitLabWebhook> {
    if mr["state"] != "opened" {
        return None;
    }
    let iid = mr["iid"].as_u64().filter(|iid| *iid > 0)?;
    let sha = nonempty_string(&mr["sha"])?;
    nonempty_string(&mr["author"]["username"])?;
    let mut attributes = Map::new();
    for key in [
        "iid",
        "title",
        "description",
        "state",
        "source_branch",
        "target_branch",
        "source_project_id",
        "target_project_id",
        "created_at",
        "updated_at",
        "labels",
    ] {
        attributes.insert(key.into(), mr[key].clone());
    }
    attributes.insert("action".into(), json!("open"));
    let draft = mr["draft"]
        .as_bool()
        .unwrap_or(mr["work_in_progress"] == true);
    attributes.insert("draft".into(), json!(draft));
    attributes.insert("url".into(), mr["web_url"].clone());
    attributes.insert("author_id".into(), mr["author"]["id"].clone());
    attributes.insert("last_commit".into(), json!({"id": sha}));
    Some(ParsedGitLabWebhook {
        event: "Merge Request Hook".into(),
        delivery_id: format!(
            "backlog:{project}:{iid}:{sha}:{}",
            mr["updated_at"].as_str().unwrap_or_default()
        ),
        instance_host: Some(host.to_owned()),
        payload: json!({
            "object_kind": "merge_request",
            "user": {"id": mr["author"]["id"], "username": mr["author"]["username"]},
            "project": {"id": project, "path_with_namespace": slug},
            "object_attributes": attributes,
            "assignees": mr["assignees"],
            "reviewers": mr["reviewers"],
        }),
    })
}

/// Turns an opened event into what the stored cards still need: `None` when
/// every card already has this head and readiness, an update otherwise.
fn against_cards(
    mut event: ParsedGitLabWebhook,
    stored: &[Option<(String, bool)>],
) -> Option<ParsedGitLabWebhook> {
    if stored.is_empty() {
        return Some(event);
    }
    let attributes = &mut event.payload["object_attributes"];
    let head = attributes["last_commit"]["id"].as_str().unwrap_or_default();
    let draft = attributes["draft"].as_bool().unwrap_or_default();
    let missing = stored.iter().any(|card| match card {
        None => true,
        Some((old, was_draft)) => !old.eq_ignore_ascii_case(head) || (*was_draft && !draft),
    });
    if !missing {
        return None;
    }
    if let Some(old) = stored
        .iter()
        .filter_map(|card| card.as_ref().map(|(sha, _)| sha))
        .find(|old| !old.eq_ignore_ascii_case(head))
    {
        attributes["oldrev"] = json!(old);
    }
    attributes["action"] = json!("update");
    Some(event)
}

/// Lists one page of the next repository and returns the events to deliver.
async fn page(storage: &ProjectReads, cursor: &mut Cursor) -> PollResult<Vec<ParsedGitLabWebhook>> {
    let pool = &storage.pool;
    let Some(client) = storage.gitlab.as_ref() else {
        return Ok(Vec::new());
    };
    let Some((key, host, repository, slug)) =
        sqlx::query_as::<_, (String, String, String, String)>(NEXT)
            .bind(&cursor.repository)
            .fetch_optional(pool)
            .await?
    else {
        cursor.repository.clear();
        cursor.page = 1;
        return Ok(Vec::new());
    };
    let page = if key == cursor.repository {
        cursor.page.max(1)
    } else {
        1
    };
    // Advance on failure too so an unreachable repository cannot starve the others.
    cursor.repository = format!("{key}~");
    cursor.page = 1;

    let host = normalize_subscription_host(&host);
    if !client.serves(&host) {
        return Ok(Vec::new());
    }
    let project_id: u64 = repository.parse()?;
    let source = encode_canonical_source_id(&host, &repository);
    let Some(config) = get_config(pool, "local", &["gitlab"], true).await? else {
        return Ok(Vec::new());
    };
    let selection = &config["gitlab"];
    if !selection_enabled(selection)?
        || !selection_source_ids(selection)?.contains(&source.as_str())
    {
        return Ok(Vec::new());
    }
    let linked: Vec<String> = linked_projects(pool, "gitlab", None, &repository, Some(&host))
        .await?
        .into_iter()
        .filter_map(|(org, project)| (org == "local").then_some(project))
        .collect();
    let projects: Vec<String> = sqlx::query_scalar(SUBSCRIBED)
        .bind(&source)
        .bind(&linked)
        .fetch_all(pool)
        .await?;
    if projects.is_empty() {
        return Ok(Vec::new());
    }

    let listed = client
        .open_merge_requests(&repository, page, PER_PAGE)
        .await
        .map_err(|error| format!("{slug}: {error}"))?;
    if listed.len() == PER_PAGE {
        cursor.repository = key;
        cursor.page = page.checked_add(1).ok_or("GitLab page overflow")?;
    }
    let mut events: Vec<(String, ParsedGitLabWebhook)> = Vec::new();
    for mr in &listed {
        let Some(event) = opened(mr, &host, project_id, &slug) else {
            continue;
        };
        let Some((key, _)) = gitlab_mr_target(&event, &host) else {
            continue;
        };
        let source = format!("pull-request:{key}");
        if event.payload["object_attributes"]["draft"] == true {
            let stored_card: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM factory_work_item_sources
                 WHERE org_id='local' AND factory_project_id=ANY($1) AND integration_id='gitlab'
                   AND source_type='pull-request' AND external_id=$2)",
            )
            .bind(&projects)
            .bind(&source)
            .fetch_one(pool)
            .await?;
            if !stored_card {
                continue;
            }
        }
        events.push((source, event));
    }
    let keys: Vec<&str> = events.iter().map(|(key, _)| key.as_str()).collect();
    let stored: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(STORED_HEADS)
        .bind(&projects)
        .bind(&keys)
        .fetch_all(pool)
        .await?;
    Ok(events
        .into_iter()
        .filter_map(|(key, event)| {
            let cards: Vec<Option<(String, bool)>> = stored
                .iter()
                .filter(|(card, _, _)| *card == key)
                .map(|(_, head, draft)| {
                    head.clone()
                        .map(|head| (head, draft.as_deref() == Some("true")))
                })
                .collect();
            against_cards(event, &cards)
        })
        .collect())
}

async fn poll(storage: &ProjectReads, feed: &Feed, cursor: &mut Cursor) -> u64 {
    let events = match page(storage, cursor).await {
        Ok(events) => events,
        Err(error) => {
            tracing::warn!(%error, "GitLab merge request listing failed");
            return 0;
        }
    };
    cursor.handled.retain(|_, at| at.elapsed() < REPEAT);
    let mut accepted = 0;
    for event in events {
        if cursor.handled.contains_key(&event.delivery_id) {
            continue;
        }
        match gitlab_ignored(storage, feed, &event).await {
            Ok(ignored) => accepted += u64::from(!ignored),
            Err(error) => {
                tracing::warn!(%error, delivery = %event.delivery_id, "GitLab merge request intake failed");
                continue;
            }
        }
        cursor
            .handled
            .insert(event.delivery_id, tokio::time::Instant::now());
    }
    accepted
}

/// Webhooks cannot reach an app that listens on loopback, so open merge
/// requests are polled and delivered as the webhooks GitLab would have sent.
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
            accepted = async { interval.tick().await; poll(&storage, &feed, &mut cursor).await } => {
                count = count.saturating_add(accepted);
            }
        }
    }
}

#[cfg(test)]
#[path = "factory-gitlab-backlog-tests.rs"]
mod tests;
