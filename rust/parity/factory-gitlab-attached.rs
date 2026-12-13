use chrono::{SubsecRound as _, Utc};
use factory_boards::{board_flow, semantics::newest_owned_open_pull_request_number};
use factory_decisions::js_date::parse_js_date;
use factory_integration_core::pull_request_head::{HeadInput, WorkItemCard, head_update};
use mastra_contracts::gitlab_rules_events::update_event_for;
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};

use super::super::{
    factory_work_item_patch_source::MetadataPatch, factory_work_item_wire::card_wire,
};
use super::{
    Feed, OrderError, ProjectReads, Source, authoring, bump_board_version, nonempty_string,
    record_evaluation,
};

#[derive(sqlx::FromRow)]
struct Card {
    id: String,
    revision: i32,
    board: Value,
    work: Value,
    source: Value,
}

async fn cards(
    conn: &mut PgConnection,
    (org, project): (&str, &str),
    key: &str,
    owner: Option<&str>,
) -> sqlx::Result<Vec<Card>> {
    sqlx::query_as("SELECT b.id::text,b.revision,to_jsonb(b) AS board,to_jsonb(w) AS work,to_jsonb(s) AS source
    FROM factory_work_item_sources s
    JOIN factory_work_items w ON w.org_id=s.org_id AND w.factory_project_id=s.factory_project_id AND w.id::text=s.work_item_id
    JOIN factory_board_items b ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id AND b.work_item_id=s.work_item_id
    WHERE s.org_id=$1 AND s.factory_project_id=$2 AND
      CASE WHEN $4::text IS NULL THEN s.integration_id='gitlab'
        AND s.source_type='pull-request' AND s.external_id IN ($3,'pull-request:' || $3)
      ELSE b.id::text=$4 AND s.role='origin' END
    LIMIT 2 FOR UPDATE OF b,w,s")
    .bind(org).bind(project).bind(key).bind(owner).fetch_all(conn).await
}

fn timestamp(value: &Value) -> Option<i64> {
    value.as_str().and_then(parse_js_date)
}

fn close_patch(card: &Value, iid: i64, at: Option<i64>, merged: bool) -> Option<Value> {
    let metadata = &card["metadata"];
    let mut events = metadata["mergeRequestEvents"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    let key = iid.to_string();
    let last = events.get(&key);
    let previous = last.and_then(|event| event["at"].as_i64());
    if at.zip(previous).is_some_and(|(next, prev)| next <= prev) {
        return None;
    }
    let event = json!({"at":at.or(previous),"open":false});
    if last == Some(&event) && metadata["openPullRequestNumber"] != iid {
        return None;
    }
    events.insert(key, event);
    let mut patch = json!({"mergeRequestEvents":events});
    if metadata["openPullRequestNumber"] == iid {
        patch["openPullRequestNumber"] =
            json!(newest_owned_open_pull_request_number(card, Some(iid)));
        if merged && metadata["reviewVerdict"].is_string() {
            patch["reviewVerdict"] = Value::Null;
        }
    }
    Some(patch)
}

fn head_patch(card: &mut Value, row: &Card, org: &str, mr: &Value, iid: i64) -> Option<Value> {
    let commit = &mr["last_commit"];
    let sha = nonempty_string(&commit["id"])?.to_lowercase();
    let input = HeadInput {
        org_id: org,
        id: &row.id,
        head_sha: &sha,
        head_at: timestamp(&mr["updated_at"]).or_else(|| timestamp(&commit["timestamp"])),
        delivery_id: None,
        owned_pull_request_number: Some(iid),
    };
    let item = WorkItemCard {
        org_id: org.into(),
        id: row.id.clone(),
        revision: i64::from(row.revision),
        metadata: card["metadata"].take(),
        work_item: card["workItem"].take(),
    };
    Some(head_update(&item, &input)?.patch["metadata"].take())
}

pub(super) async fn apply(
    storage: &ProjectReads,
    feed: &Feed,
    targets: &[(String, String)],
    (host, repository, username): (&str, &str, &str),
    identity: &str,
    name: &str,
    event: &ParsedGitLabWebhook,
) -> Result<bool, OrderError> {
    let [(org, project)] = targets else {
        return Ok(true);
    };
    let scope = (org.as_str(), project.as_str());
    let Some((key, branch)) = super::gitlab_mr_target(event, host) else {
        return Ok(true);
    };
    let payload = &event.payload;
    let mr = &payload["object_attributes"];
    let Some(iid) = mr["iid"].as_i64().filter(|iid| *iid > 0) else {
        return Ok(true);
    };
    let merged = name == "mergeRequestMerged";
    let closing = merged || name == "mergeRequestClosed";
    if !closing
        && update_event_for(&json!({"event":name,"item":{}}), payload.get("changes")).is_some()
    {
        return Ok(true);
    }
    let trusted_merge = merged
        && branch.is_some()
        && mr["state"] == "merged"
        && match storage.gitlab.as_ref() {
            Some(client) if client.serves(host) => {
                client.webhook_actor(host, repository, username).await == (true, false)
            }
            _ => false,
        };
    let mut tx = storage.pool.begin().await?;
    Source::new("gitlab-pr", &key)
        .lock(&mut tx, org, project)
        .await?;
    let mut rows = cards(&mut tx, scope, &key, None).await?;
    let attached = !rows.is_empty();
    if !attached {
        let changes = &payload["changes"];
        if (name == "mergeRequestUpdated"
            && (changes.get("labels").is_some() || changes.get("assignees").is_some()))
            || super::related_work_item_exists(&mut tx, targets, std::slice::from_ref(&key)).await?
        {
            return Ok(true);
        }
        let owners = match branch {
            Some(branch) => {
                super::branch_owners(&mut tx, scope, (host, repository), branch, &key).await?
            }
            None => Vec::new(),
        };
        match owners.as_slice() {
            [] => {
                if !merged {
                    record_evaluation(
                        &mut tx,
                        org,
                        project,
                        identity,
                        None,
                        None,
                        Utc::now().trunc_subsecs(3),
                    )
                    .await?;
                }
                tx.commit().await?;
                return Ok(false);
            }
            [owner] if (!merged || trusted_merge) && owner.compatible => {
                rows = cards(&mut tx, scope, &key, Some(&owner.id)).await?
            }
            _ => return Ok(true),
        }
    }
    let [row] = rows.as_mut_slice() else {
        return Ok(true);
    };
    if (merged && attached)
        || row.board["board"] != "work"
        || (attached
            && (row.source["role"] != "attached"
                || row.source["provider"] != "gitlab"
                || row.source["external_id"] != format!("pull-request:{key}")))
    {
        return Ok(true);
    }
    let Some((board, role)) = authoring::work_board(&mut tx, org, project).await? else {
        return Ok(true);
    };
    let Some(build) = board_flow(&board).build else {
        return Ok(true);
    };
    if row.board["stages"] != json!([build])
        || board
            .events()
            .iter()
            .any(|rules| rules.integration == "gitlab")
    {
        return Ok(true);
    }
    let Json(sources): Json<Vec<Value>> = sqlx::query_scalar(
        "SELECT jsonb_agg(to_jsonb(s) ORDER BY s.created_at,s.id) FROM factory_work_item_sources s
         WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3",
    )
    .bind(org)
    .bind(project)
    .bind(row.source["work_item_id"].as_str())
    .fetch_one(&mut *tx)
    .await?;
    let mut origins = sources.iter().filter(|s| s["role"] != "attached");
    if !origins
        .next()
        .is_some_and(|s| s["role"] == "origin" && s["source_type"] != "pull-request")
        || origins.next().is_some()
        || (!attached && sources.iter().any(|s| s["source_type"] == "pull-request"))
    {
        return Ok(true);
    }
    let Ok(mut card) = card_wire(&row.board, &row.work, &sources) else {
        return Ok(true);
    };
    let patch = if closing {
        if attached {
            MetadataPatch::settle_pull_request(false)
                .update_source(&mut tx, &mut row.source)
                .await?;
        }
        close_patch(&card, iid, timestamp(&mr["updated_at"]), merged)
    } else if attached {
        head_patch(&mut card, row, org, mr, iid)
    } else {
        None
    };
    let changed = (closing && attached) || patch.is_some();
    let mut revision = row.revision;
    if changed {
        revision = sqlx::query_scalar(
            "UPDATE factory_board_items SET
             metadata=CASE WHEN $4::jsonb IS NULL THEN metadata ELSE COALESCE(metadata,'{}'::jsonb) || $4 END,
             revision=revision+($4::jsonb IS NOT NULL)::int,
             updated_at=CASE WHEN $4::jsonb IS NULL THEN updated_at ELSE date_trunc('milliseconds',statement_timestamp()) END,
             changed_at=GREATEST(date_trunc('milliseconds',clock_timestamp()),date_trunc('milliseconds',changed_at)+interval '1 millisecond')
             WHERE org_id=$1 AND factory_project_id=$2 AND id=$3::uuid AND revision=$5 RETURNING revision"
        )
        .bind(org)
        .bind(project)
        .bind(&row.id)
        .bind(patch)
        .bind(row.revision)
        .fetch_one(&mut *tx)
        .await?;
        bump_board_version(&mut *tx, org, project).await?;
    }
    let receipt = if closing { row.revision } else { revision };
    let effect=merged.then(|| (
        json!({"type":"gitlab","username":username,"trusted":true,"factoryAuthored":false}),
        json!({"type":"sendMessage","role":role,
            "idempotencyKey":format!("{identity}:assess-work-completion"),
            "message":format!("GitLab merge request !{iid} merged. Assess whether the linked work item is complete. Do not move it to a finished phase solely because this merge request merged.")})
    ));
    let recorded = record_evaluation(
        &mut tx,
        org,
        project,
        identity,
        effect.as_ref().map(|(actor, decision)| (actor, decision)),
        Some((&row.id, receipt)),
        Utc::now().trunc_subsecs(3),
    )
    .await?;
    let response = if let Some((_, decision)) = effect {
        let Some(source_id) = recorded else {
            return Ok(false);
        };
        let Some(branch) = branch else {
            return Ok(true);
        };
        let Some(authoring::Target::Active(active)) =
            authoring::target(&row.id, &mut tx, storage, org, project, branch, &role).await?
        else {
            return Ok(true);
        };
        let Some(content) = active
            .deliver(&mut tx, board, &role, &decision, source_id)
            .await?
        else {
            return Ok(true);
        };
        Some((active, content))
    } else {
        None
    };
    tx.commit().await?;
    if changed {
        feed.touch(project);
    }
    if let Some((active, content)) = response {
        active.respond(storage, &content).await?;
    }
    Ok(false)
}
