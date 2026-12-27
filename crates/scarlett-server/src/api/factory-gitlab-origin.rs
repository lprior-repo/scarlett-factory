use super::*;
use scarlett_runtime::agents::phase_runner::WorkItemFacts;
use scarlett_runtime::gitlab::gitlab_rules::merge_request_head;

const REVIEW_PHASE: &str = "pr-review";

/// The work card a merge request was filed as, locked for the update.
const CARD: &str =
    "SELECT b.id::text, b.stages,
   COALESCE(b.metadata::jsonb,'{}'::jsonb) ||
     CASE WHEN s.metadata ? 'draft' THEN jsonb_build_object('draft', s.metadata->'draft') ELSE '{}'::jsonb END AS metadata,
   s.id::text AS source_id, s.url, w.title
 FROM factory_work_item_sources s
 JOIN factory_work_items w ON w.org_id=s.org_id AND w.factory_project_id=s.factory_project_id
   AND w.id::text=s.work_item_id
 JOIN factory_board_items b ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id
   AND b.work_item_id=s.work_item_id
 WHERE s.org_id=$1 AND s.factory_project_id=$2 AND s.integration_id='gitlab'
   AND s.source_type='pull-request' AND s.role='origin' AND s.external_id='pull-request:' || $3
   AND b.board='work'
 FOR UPDATE OF b,w,s";

/// A review that has not started reads the head when it does, so it already
/// covers a newer push.
const REVIEW_WAITING: &str = "SELECT EXISTS (SELECT 1 FROM factory_deferred_decisions d
     WHERE d.org_id=$1 AND d.factory_project_id=$2 AND d.work_item_id=$3
       AND d.decision->>'type'='invokeSkill' AND d.status IN ('proposed','pending','retry')
       AND d.decision->>'role'=$4 AND d.decision->>'skillName'=$5
       AND right(d.idempotency_key, length(':pr-review:' || $5)) = ':pr-review:' || $5)
   OR EXISTS (SELECT 1 FROM factory_run_bindings r JOIN factory_pending_starts p ON p.binding_id=r.id::text
     WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.work_item_id=$3 AND r.status='active'
       AND r.role=$4 AND p.status IN ('pending','retry'))";

#[derive(sqlx::FromRow)]
struct Card {
    id: String,
    stages: Value,
    metadata: Value,
    source_id: String,
    url: Option<String>,
    title: String,
}

/// Records a push to merge requests that have their own card and asks for a new
/// review of those in the review phase. Returns whether any target has such a card.
pub(super) async fn updated(
    storage: &ProjectReads,
    feed: &Feed,
    targets: &[(String, String)],
    host: &str,
    identity: &str,
    event: &ParsedGitLabWebhook,
) -> Result<bool, OrderError> {
    let Some((key, _)) = gitlab_mr_target(event, host) else {
        return Ok(false);
    };
    let mut found = false;
    for (org, project) in targets {
        let mut tx = storage.pool.begin().await?;
        Source::new("gitlab-pr", &key)
            .lock(&mut tx, org, project)
            .await?;
        let mut cards: Vec<Card> = sqlx::query_as(CARD)
            .bind(org)
            .bind(project)
            .bind(&key)
            .fetch_all(&mut *tx)
            .await?;
        let [card] = cards.as_mut_slice() else {
            continue;
        };
        found = true;
        if record_push(&mut tx, org, project, identity, card, event).await? {
            tx.commit().await?;
            feed.touch(project);
        }
    }
    Ok(found)
}

async fn record_push(
    tx: &mut PgConnection,
    org: &str,
    project: &str,
    identity: &str,
    card: &mut Card,
    event: &ParsedGitLabWebhook,
) -> Result<bool, OrderError> {
    let mr = &event.payload["object_attributes"];
    let Some((sha, Some(at))) = merge_request_head(mr) else {
        return Ok(false);
    };
    let recorded = &card.metadata;
    let incoming_draft = mr["draft"]
        .as_bool()
        .or_else(|| mr["work_in_progress"].as_bool());
    let ready = incoming_draft == Some(false) && recorded["draft"] == true;
    if (recorded["pullRequestHeadSha"]
        .as_str()
        .is_some_and(|old| old.eq_ignore_ascii_case(&sha))
        || recorded["pullRequestHeadAt"]
            .as_i64()
            .is_some_and(|recorded| recorded >= at))
        && !ready
    {
        return Ok(false);
    }
    if let Some(draft) = incoming_draft {
        card.metadata["draft"] = json!(draft);
    }
    let now = Utc::now().trunc_subsecs(3);
    let revision: i32 = sqlx::query_scalar(
        "UPDATE factory_board_items SET metadata=COALESCE(metadata,'{}'::jsonb) || $2,
           revision=revision+1, updated_at=$3,
           changed_at=GREATEST($3,changed_at + interval '1 millisecond')
         WHERE id=$1::uuid RETURNING revision",
    )
    .bind(&card.id)
    .bind(json!({"pullRequestHeadSha":sha,"pullRequestHeadAt":at,
        "pullRequestHeadDeliveryId":event.delivery_id,"draft":card.metadata["draft"]}))
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;
    let mut branches: Map<String, Value> = [
        ("headBranch", "source_branch"),
        ("baseBranch", "target_branch"),
    ]
    .into_iter()
    .filter_map(|(key, field)| Some((key.to_owned(), json!(nonempty_string(&mr[field])?))))
    .collect();
    if let Some(draft) = incoming_draft {
        branches.insert("draft".into(), json!(draft));
    }
    sqlx::query(
        "UPDATE factory_work_item_sources SET metadata=COALESCE(metadata,'{}'::jsonb) || $2,
           revision=revision+1, updated_at=$3 WHERE id=$1::uuid",
    )
    .bind(&card.source_id)
    .bind(Value::Object(branches))
    .bind(now)
    .execute(&mut *tx)
    .await?;
    bump_board_version(&mut *tx, org, project).await?;

    if card.stages == json!([REVIEW_PHASE]) {
        let promoted = ready && promote_review(tx, org, project, card, now).await?;
        if !promoted {
            request_review(
                tx,
                org,
                project,
                &format!("{identity}:head:{at}"),
                card,
                revision,
                now,
            )
            .await?;
        }
    }
    Ok(true)
}

async fn promote_review(
    tx: &mut PgConnection,
    org: &str,
    project: &str,
    card: &Card,
    now: chrono::DateTime<Utc>,
) -> Result<bool, OrderError> {
    let Some(start) = review_start(tx, org, project).await? else {
        return Ok(false);
    };
    if !start.automatic || start.status(&card.metadata) != "pending" {
        return Ok(false);
    }
    let role = start.runner["context"].as_str().unwrap_or_default();
    let skill = start.runner["skill"].as_str().unwrap_or_default();
    let changed = sqlx::query(
        "WITH candidate AS (
           SELECT id FROM factory_deferred_decisions
           WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3
             AND status='proposed' AND decision->>'type'='invokeSkill'
             AND decision->>'role'=$5 AND decision->>'skillName'=$6
             AND right(idempotency_key, length(':pr-review:' || $6)) = ':pr-review:' || $6
           ORDER BY created_at DESC, id DESC LIMIT 1
         )
         UPDATE factory_deferred_decisions d SET status='pending', attempts=0,
            available_at=$4, completed_at=NULL, updated_at=$4
         FROM candidate c WHERE d.id=c.id",
    )
    .bind(org)
    .bind(project)
    .bind(&card.id)
    .bind(now)
    .bind(role)
    .bind(skill)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    Ok(changed > 0)
}

async fn request_review(
    tx: &mut PgConnection,
    org: &str,
    project: &str,
    identity: &str,
    card: &Card,
    revision: i32,
    now: chrono::DateTime<Utc>,
) -> Result<(), OrderError> {
    let Some(start) = review_start(&mut *tx, org, project).await? else {
        return Ok(());
    };
    let role = start.runner["context"].as_str().unwrap_or_default();
    let skill = start.runner["skill"].as_str().unwrap_or_default();
    let waiting: bool = sqlx::query_scalar(REVIEW_WAITING)
        .bind(org)
        .bind(project)
        .bind(&card.id)
        .bind(role)
        .bind(skill)
        .fetch_one(&mut *tx)
        .await?;
    if waiting {
        return Ok(());
    }
    let decisions = super::super::factory_work_item_transition_store::phase_decisions(
        &start.runner,
        REVIEW_PHASE,
        "pull_request.synchronized",
        identity,
        false,
        WorkItemFacts {
            title: card.title.clone(),
            source: "gitlab-pr".into(),
            url: card.url.clone(),
            metadata: Some(card.metadata.clone()),
        },
    );
    let result = json!({"status":"accepted","itemId":card.id,"revision":revision,
        "stage":REVIEW_PHASE,"decisions":decisions});
    let (Some(evaluation), Some(decision)) = (
        record_result(&mut *tx, org, project, identity, &result, now).await?,
        decisions.get(0),
    ) else {
        return Ok(());
    };
    super::super::factory_intake_route_again_file::queue_run(
        &mut *tx,
        org,
        project,
        &evaluation,
        &card.id,
        json!([{"ingressId":identity,"decisionType":"upsertLinkedWorkItem"}]),
        decision,
        start.status(&card.metadata),
        now,
    )
    .await?;
    Ok(())
}
