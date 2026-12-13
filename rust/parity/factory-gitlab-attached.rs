use chrono::{SubsecRound as _, Utc};
use factory_boards::{board_flow, semantics::newest_owned_open_pull_request_number};
use factory_decisions::js_date::parse_js_date;
use factory_integration_core::pull_request_head::{HeadInput, WorkItemCard, head_update};
use mastra_contracts::gitlab_rules_events::update_event_for;
use serde_json::{Value, json};
use sqlx::{PgPool, types::Json};

use super::super::{
    factory_work_item_patch_source::MetadataPatch, factory_work_item_wire::card_wire,
};
use super::{
    Feed, OrderError, Source, authoring, bump_board_version, nonempty_string, record_evaluation,
};

#[derive(sqlx::FromRow)]
struct Attached {
    id: String,
    revision: i32,
    board: Value,
    work: Value,
    source: Value,
}

const ATTACHED: &str = "SELECT b.id::text,b.revision,to_jsonb(b) AS board,to_jsonb(w) AS work,to_jsonb(s) AS source
    FROM factory_work_item_sources s
    JOIN factory_work_items w ON w.org_id=s.org_id AND w.factory_project_id=s.factory_project_id AND w.id::text=s.work_item_id
    JOIN factory_board_items b ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id AND b.work_item_id=s.work_item_id
    WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.integration_id='gitlab'
      AND s.source_type='pull-request' AND s.external_id IN ($3,'pull-request:' || $3)
    LIMIT 2 FOR UPDATE OF b,w,s";

fn timestamp(value: &Value) -> Option<i64> {
    value.as_str().and_then(parse_js_date)
}

fn close_patch(card: &Value, iid: i64, at: Option<i64>) -> Option<Value> {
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
    }
    Some(patch)
}

fn head_patch(card: &mut Value, row: &Attached, org: &str, mr: &Value, iid: i64) -> Option<Value> {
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
    pool: &PgPool,
    feed: &Feed,
    (org, project): (&str, &str),
    identity: &str,
    key: &str,
    name: &str,
    payload: &Value,
) -> Result<bool, OrderError> {
    let mr = &payload["object_attributes"];
    let Some(iid) = mr["iid"].as_i64().filter(|iid| *iid > 0) else {
        return Ok(true);
    };
    let closing = name == "mergeRequestClosed";
    if !closing
        && update_event_for(&json!({"event":name,"item":{}}), payload.get("changes")).is_some()
    {
        return Ok(true);
    }
    let mut tx = pool.begin().await?;
    Source::new("gitlab-pr", key)
        .lock(&mut tx, org, project)
        .await?;
    let mut rows = sqlx::query_as::<_, Attached>(ATTACHED)
        .bind(org)
        .bind(project)
        .bind(key)
        .fetch_all(&mut *tx)
        .await?;
    let [row] = rows.as_mut_slice() else {
        return Ok(true);
    };
    if row.source["role"] != "attached"
        || row.source["provider"] != "gitlab"
        || row.source["external_id"] != format!("pull-request:{key}")
        || row.board["board"] != "work"
    {
        return Ok(true);
    }
    let Some((board, _)) = authoring::work_board(&mut tx, org, project).await? else {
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
    {
        return Ok(true);
    }
    let Ok(mut card) = card_wire(&row.board, &row.work, &sources) else {
        return Ok(true);
    };
    let patch = if closing {
        MetadataPatch::settle_pull_request(false)
            .update_source(&mut tx, &mut row.source)
            .await?;
        close_patch(&card, iid, timestamp(&mr["updated_at"]))
    } else {
        head_patch(&mut card, row, org, mr, iid)
    };
    let changed = closing || patch.is_some();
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
    record_evaluation(
        &mut tx,
        org,
        project,
        identity,
        None,
        Some((&row.id, receipt)),
        Utc::now().trunc_subsecs(3),
    )
    .await?;
    tx.commit().await?;
    if changed {
        feed.touch(project);
    }
    Ok(false)
}
