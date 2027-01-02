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
     JOIN projects p ON p.id::text=c.factory_project_id AND p.org_id=i.org_id
     JOIN intake_source_subscriptions s ON s.org_id=p.org_id AND s.factory_project_id=p.id::text
       AND s.integration_id=i.integration_id
     WHERE pr.repository_id=r.id::text)
 ORDER BY r.id::text COLLATE "C" LIMIT 1"#;

const SUBSCRIBED: &str = "SELECT DISTINCT s.factory_project_id, c.id::text AS connection_id
 FROM intake_source_subscriptions s JOIN projects p ON p.id::text=s.factory_project_id AND p.org_id=s.org_id
 JOIN factory_project_source_control_connections c ON c.factory_project_id=s.factory_project_id AND c.integration_id=s.integration_id
 JOIN factory_project_repositories pr ON pr.connection_id=c.id::text AND pr.repository_id=$2
 JOIN source_control_repositories r ON r.id::text=pr.repository_id AND r.installation_id=c.installation_id
 WHERE s.org_id='local' AND s.integration_id='gitlab' AND s.source_id=$1
 ORDER BY s.factory_project_id, connection_id LIMIT 1001";

const STORED_HEADS: &str = "SELECT s.factory_project_id AS project, s.external_id, b.metadata->>'pullRequestHeadSha' AS head,
    COALESCE(s.metadata->>'draft', b.metadata->>'draft') AS draft,
    COALESCE(s.role='origin' AND b.board='work' AND b.stages='[\"pr-review\"]'::jsonb
      AND b.metadata->>'authorTrusted'='true'
      AND (lower(b.metadata->>'reviewedHeadSha') IS DISTINCT FROM lower(b.metadata->>'pullRequestHeadSha')
           OR b.metadata->>'reviewVerdict' IS NULL), false) AS uncovered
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

#[derive(sqlx::FromRow)]
struct Stored {
    project: String,
    external_id: String,
    head: Option<String>,
    draft: Option<String>,
    uncovered: bool,
}

struct Delivery {
    project: String,
    event: ParsedGitLabWebhook,
    repair: bool,
}

/// A shared repository can need an opening in one project, a push in another,
/// and no delivery at all in a third.
fn against_card(
    event: &ParsedGitLabWebhook,
    project: &str,
    card: Option<&Stored>,
) -> Option<Delivery> {
    let attributes = &event.payload["object_attributes"];
    let draft = attributes["draft"] == true;
    let mut delivery = Delivery {
        project: project.to_owned(),
        event: event.clone(),
        repair: false,
    };
    let Some(card) = card else {
        return (!draft).then_some(delivery);
    };
    let head = attributes["last_commit"]["id"].as_str()?;
    let update = &mut delivery.event.payload["object_attributes"];
    if let Some(old) = &card.head {
        if !old.eq_ignore_ascii_case(head) {
            update["oldrev"] = json!(old);
        } else if draft || card.draft.as_deref() != Some("true") {
            if draft || !card.uncovered {
                return None;
            }
            delivery.repair = true;
        }
    }
    update["action"] = json!("update");
    Some(delivery)
}

/// Lists one page of the next repository and returns the events to deliver.
async fn page(storage: &ProjectReads, cursor: &mut Cursor) -> PollResult<Vec<Delivery>> {
    let pool = &storage.pool;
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
    let subscriptions: Vec<(String, String)> = sqlx::query_as(SUBSCRIBED)
        .bind(&source).bind(&key).fetch_all(pool).await?;
    if subscriptions.len() > 1000 {
        return Err("GitLab repository subscription limit exceeded".into());
    }
    let Some((first_project, connection)) = subscriptions.first() else {
        return Ok(Vec::new());
    };
    let Some(client) = storage.gitlab_for("local", first_project, connection).await? else {
        return Ok(Vec::new());
    };
    let projects: Vec<String> = subscriptions.into_iter().map(|(project, _)| project).collect();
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
        events.push((source, event));
    }
    let keys: Vec<&str> = events.iter().map(|(key, _)| key.as_str()).collect();
    let stored: Vec<Stored> = sqlx::query_as(STORED_HEADS)
        .bind(&projects)
        .bind(&keys)
        .fetch_all(pool)
        .await?;
    let mut deliveries = Vec::new();
    for (key, event) in events {
        for project in &projects {
            let card = stored
                .iter()
                .find(|row| row.project == *project && row.external_id == key);
            if let Some(delivery) = against_card(&event, project, card) {
                deliveries.push(delivery);
            }
        }
    }
    Ok(deliveries)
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
    for Delivery {
        project,
        event,
        repair,
    } in events
    {
        if repair {
            match origin::recover(storage, feed, &project, &event).await {
                Ok(queued) => accepted += u64::from(queued),
                Err(error) => tracing::warn!(%error, %project, "GitLab review recovery failed"),
            }
            continue;
        }
        let key = format!("{project}:{}", event.delivery_id);
        if cursor.handled.contains_key(&key) {
            continue;
        }
        match gitlab_ignored(storage, feed, &event, Some(&project)).await {
            Ok(ignored) => accepted += u64::from(!ignored),
            Err(error) => {
                tracing::warn!(%error, delivery = %event.delivery_id, "GitLab merge request intake failed");
                continue;
            }
        }
        cursor.handled.insert(key, tokio::time::Instant::now());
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
    let mut interval = tokio::time::interval(Duration::from_secs(60));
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
#[path = "gitlab-backlog-tests.rs"]
mod tests;
