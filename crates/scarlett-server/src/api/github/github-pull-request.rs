use super::{
    Feed, LinkedIngest, PROVENANCE_SUBSCRIBED_SQL, ParsedWebhook, bump_board_version, record_result,
};
use crate::units::work_item_patch_source;
use chrono::{SubsecRound as _, Utc};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

fn field<'a>(payload: &'a Map<String, Value>, key: &str) -> &'a Value {
    payload.get(key).unwrap_or(&Value::Null)
}

async fn synchronize(pool: &PgPool, feed: &Feed, linked: &[(String, String)], payload: &Map<String, Value>) -> sqlx::Result<bool> {
    use crate::units::run_api::board_requests::heads::Push;
    let pull = field(payload, "pull_request");
    let Some(repository) = field(payload, "repository")["id"].as_i64().filter(|id| *id > 0) else { return Ok(false); };
    let Some(number) = pull["number"].as_i64().filter(|id| *id > 0) else { return Ok(false); };
    let Some(installation) = field(payload, "installation")["id"].as_u64() else { return Ok(false); };
    if pull["state"] != "open" || pull["base"]["repo"]["id"] != repository
        || pull["head"]["repo"]["id"] != repository { return Ok(false); }
    let (Some(branch), Some(before), Some(after)) = (pull["head"]["ref"].as_str(), field(payload, "before").as_str(), pull["head"]["sha"].as_str()) else { return Ok(false); };
    if field(payload, "after") != after { return Ok(false); }
    let installation = installation.to_string();
    let push = Push { provider: "github", repository, number, branch, host: "github.com", installation: Some(&installation), before, after };
    let mut changed = false;
    for (org, project) in linked { changed |= push.apply(pool, feed, org, project).await?; }
    Ok(changed)
}

const OWN_CARD: &str = r#"
    SELECT b.id::text, b.revision, to_jsonb(b), to_jsonb(s)
    FROM factory_work_item_sources s
    JOIN factory_board_items b ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id
        AND b.work_item_id=s.work_item_id
    WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.provider='github'
        AND s.integration_id='github' AND s.source_type='pull-request'
        AND s.external_id=ANY($3::text[]) AND s.workspace_id IS NULL
    ORDER BY s.id
    FOR UPDATE OF b,s
"#;

pub(super) async fn sync(
    pool: &PgPool,
    feed: &Feed,
    linked: &[(String, String)],
    parsed: &ParsedWebhook,
    repository_id: &str,
    ingest: &LinkedIngest,
) -> sqlx::Result<bool> {
    let payload = &parsed.payload;
    let pull = field(payload, "pull_request");
    let action = field(payload, "action").as_str();
    if parsed.event == "pull_request" && action == Some("synchronize") {
        return synchronize(pool, feed, linked, payload).await;
    }
    let patch = match (parsed.event.as_str(), action) {
        ("pull_request", Some("closed")) => {
            let Some(merged) = pull["merged"].as_bool() else {
                return Ok(false);
            };
            json!({"state":"closed", "merged":merged})
        }
        ("pull_request", Some("reopened")) => {
            let mut patch = json!({"state":"open", "merged":false});
            if let Some(draft) = pull["draft"].as_bool() {
                patch["draft"] = Value::Bool(draft);
            }
            patch
        }
        _ => return Ok(false),
    };
    let Some(number) = pull["number"].as_u64().filter(|n| *n > 0) else {
        return Ok(false);
    };
    let Some(repo) = field(payload, "repository")["full_name"].as_str() else {
        return Ok(false);
    };
    let by_repo = format!("github:{repository_id}:pull-request:{number}");
    let by_number = format!("github-pr:{number}");
    let ids = [
        format!("pull-request:{by_repo}"),
        format!("pull-request:{by_number}"),
        by_repo,
        by_number,
    ];
    let path = format!("/{repo}/pull/{number}");
    let mut tx = pool.begin().await?;
    if sqlx::query_scalar::<_, bool>(PROVENANCE_SUBSCRIBED_SQL)
        .bind(&ingest.provenance_target)
        .fetch_one(&mut *tx)
        .await?
    {
        return Ok(false);
    }
    let mut changed = Vec::new();
    let mut handled = false;
    let now = Utc::now().trunc_subsecs(3);
    for (org, project) in linked {
        let mut cards = sqlx::query_as::<_, (String, i32, Value, Value)>(OWN_CARD)
            .bind(org)
            .bind(project)
            .bind(&ids[..])
            .fetch_all(&mut *tx)
            .await?;
        let mut updated = false;
        for (id, revision, board, source) in cards.iter_mut() {
            let meta = &source["metadata"];
            let repository = &field(payload, "repository")["id"];
            if !repository.is_u64()
                || meta["githubRepositoryId"] != *repository
                || meta["githubPullRequestNumber"] != number
                || source["url"].as_str().is_some_and(|url| {
                    !url::Url::parse(url).is_ok_and(|url| url.path().trim_end_matches('/') == path)
                })
            {
                continue;
            }
            let Some(plan) = work_item_patch_source::plan(board, source, &patch) else {
                continue;
            };
            let receipt = json!({"status":"accepted", "itemId":id.as_str(), "revision":*revision, "code":null, "reason":null, "decisions":[]});
            let identity = format!(
                "{}:{}",
                ingest.identity,
                source["id"].as_str().unwrap_or_default()
            );
            if record_result(&mut tx, org, project, &identity, &receipt, now)
                .await?
                .is_none()
            {
                continue;
            }
            if plan.update_source(&mut tx, source).await? {
                handled = true;
                sqlx::query("UPDATE factory_board_items SET changed_at=GREATEST(date_trunc('milliseconds',clock_timestamp()),date_trunc('milliseconds',changed_at)+interval '1 millisecond') WHERE id=$1::uuid AND org_id=$2 AND factory_project_id=$3")
                    .bind(id.as_str()).bind(org).bind(project).execute(&mut *tx).await?;
                bump_board_version(&mut *tx, org, project).await?;
                updated = true;
            }
        }
        if updated {
            changed.push(project);
        }
    }
    tx.commit().await?;
    for project in changed {
        feed.touch(project);
    }
    Ok(handled)
}
