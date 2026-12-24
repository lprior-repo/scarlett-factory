use chrono::{SecondsFormat, SubsecRound as _, Utc};
use scarlett_core::contracts::gitlab_rules_events::update_event_for;
use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use scarlett_runtime::boards::{board_flow, semantics::newest_owned_open_pull_request_number};
use scarlett_runtime::integration_core::pull_request_head::{HeadInput, WorkItemCard, head_update};
use scarlett_runtime::js_date::parse_js_date;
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

async fn lock_merge_bindings(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
    key: &str,
) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar(
        "SELECT r.id::text FROM factory_run_bindings r JOIN factory_board_items b
           ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.id::text=r.work_item_id
         WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.status='active'
           AND EXISTS (SELECT 1 FROM factory_work_item_sources s
             WHERE s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id AND s.work_item_id=b.work_item_id
               AND s.integration_id='gitlab' AND s.source_type='pull-request'
               AND s.external_id IN ($3,'pull-request:' || $3))
         ORDER BY r.id FOR UPDATE OF r",
    ).bind(org).bind(project).bind(key).fetch_all(conn).await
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
    let locked_bindings = if trusted_merge {
        lock_merge_bindings(&mut tx, org, project, &key).await?
    } else {
        Vec::new()
    };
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
    if row.board["board"] != "work"
        || (attached
            && (row.source["role"] != "attached"
                || row.source["provider"] != "gitlab"
                || row.source["external_id"] != format!("pull-request:{key}")))
    {
        return Ok(true);
    }
    if merged && attached {
        let ready = sqlx::query_scalar::<_, bool>(
            "SELECT NOT EXISTS (SELECT FROM factory_work_item_subscriptions WHERE org_id=$1 AND work_item_id=$3)
             FROM factory_boards WHERE org_id=$1 AND factory_project_id=$2 AND board_key='work' FOR SHARE"
        ).bind(org).bind(project).bind(&row.id).fetch_optional(&mut *tx).await?;
        if ready != Some(true) {
            return Ok(true);
        }
    }
    let Some((board, role)) = authoring::work_board(&mut tx, org, project).await? else {
        return Ok(true);
    };
    let flow = board_flow(&board);
    let Some(build) = flow.build else {
        return Ok(true);
    };
    let terminal = merged
        && attached
        && flow
            .completed
            .as_ref()
            .is_some_and(|done| row.board["stages"] == json!([done.phase]));
    if (!terminal && row.board["stages"] != json!([build]))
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
    if merged && attached {
        let Some(branch) = branch.filter(|_| trusted_merge) else {
            return Ok(true);
        };
        let owners = super::branch_owners(&mut tx, scope, (host, repository), branch, &key).await?;
        if !matches!(owners.as_slice(), [owner] if owner.compatible && owner.id == row.id)
            || sources.len() != 2
            || row.source["metadata"]["headBranch"] != branch
            || (!row.board["metadata"]["openPullRequestNumber"].is_null()
                && row.board["metadata"]["openPullRequestNumber"] != iid)
            || !row.board["metadata"]["phaseGoal"].is_null()
            || (!row.board["metadata"]["untrustedPullRequests"].is_null()
                && row.board["metadata"]["untrustedPullRequests"] != json!([]))
            || !row.board["autonomy_armed_at"].is_null()
            || !row.board["parent_board_item_id"].is_null()
            || (!terminal
                && !matches!(
                    authoring::target(&row.id, &mut tx, storage, org, project, branch, &role)
                        .await?,
                    Some(authoring::Target::Active(_))
                ))
        {
            return Ok(true);
        }
    }
    let patch = if closing {
        if attached {
            MetadataPatch::settle_pull_request(merged)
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
    if merged {
        let Some(branch) = branch else {
            return Ok(true);
        };
        if attached {
            let Some(done) = flow.completed.filter(|done| {
                board.is_terminal(&done.phase) && board.allows_transition(&build, &done.phase)
            }) else {
                return Ok(true);
            };
            let completion = Completion {
                org,
                project,
                identity,
                username,
                iid,
                done: &done,
                locked_bindings: &locked_bindings,
            };
            if !completion
                .apply(&mut tx, row, revision, &role, branch)
                .await?
            {
                return Ok(true);
            }
            tx.commit().await?;
            feed.touch(project);
            return Ok(false);
        }
        let decision = json!({
            "type":"sendMessage","role":role,
            "idempotencyKey":format!("{identity}:assess-work-completion"),
            "message":format!("GitLab merge request !{iid} merged. Assess whether the linked work item is complete. Do not move it to a finished phase solely because this merge request merged.")
        });
        return super::GitlabMessage {
            org,
            project,
            identity,
            username,
            branch,
            item: &row.id,
            revision: receipt,
            role: &role,
            decision,
        }
        .send(tx, storage, board, changed.then_some(feed))
        .await;
    }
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

struct Completion<'a> {
    org: &'a str,
    project: &'a str,
    identity: &'a str,
    username: &'a str,
    iid: i64,
    done: &'a scarlett_runtime::boards::PhaseRef,
    locked_bindings: &'a [String],
}

impl Completion<'_> {
    async fn apply(
        &self,
        tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        row: &mut Card,
        revision: i32,
        role: &str,
        branch: &str,
    ) -> Result<bool, OrderError> {
        use super::super::{
            factory_intake_bootstrap::seed_locked,
            factory_work_item_card_update::apply_stage_transition,
            factory_work_item_transition_store::revoke_binding,
        };
        use scarlett_core::board_engine::{
            decision_route::ChainLink,
            transition_apply::{Actor, DISPATCHER_ACTOR_ID},
            transition_message::{MessageScope, TransitionText, message_commit},
        };

        let (org, project) = (self.org, self.project);
        let stage = self.done.phase.as_str();
        let key = format!("{}:work-merged", self.identity);
        let actor = Actor::Gitlab {
            username: self.username.to_owned(),
            trusted: true,
            factory_authored: false,
        };
        let text = format!(
            "GitLab merge request !{} merged; this card was moved to {}.",
            self.iid, self.done.title
        );
        let decision = scarlett_runtime::gitlab::event_rules::with_pull_request_trust(
            scarlett_runtime::gitlab::event_rules::pull_request_move_by_routes(
                "pull_request.merged",
                &json!({"idempotencyKey":key,"board":"work","stage":stage,"message":{"text":text}}),
            ),
            true,
            true,
        );
        let now = Utc::now().trunc_subsecs(3);
        let actor_json = json!(actor);
        if record_evaluation(
            tx,
            org,
            project,
            self.identity,
            Some((&actor_json, &decision, &[])),
            Some((&row.id, row.revision)),
            now,
        )
        .await?
        .is_none()
        {
            let known: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM factory_rule_ingress WHERE org_id=$1 AND factory_project_id=$2
                 AND identity=$3 AND result->>'itemId'=$4 AND result->>'status'='accepted' AND result->>'stage'=$5)"
            ).bind(org).bind(project).bind(format!("decision:{key}")).bind(&row.id).bind(stage).fetch_one(&mut **tx).await?;
            return Ok(known && row.board["stages"] == json!([stage]));
        }
        if row.board["stages"] == json!([stage]) || row.board["sessions"][role]["branch"] != branch
        {
            return Ok(false);
        }
        seed_locked(tx, org, project).await?;
        let routes: Vec<Option<bool>> = sqlx::query_scalar(
            "SELECT board_key='work' AND phase_key IS NOT DISTINCT FROM $3 AND move_to_board_key IS NULL
                AND when_condition IS NULL AND NOT outsider_pull_requests_gated
             FROM factory_intake_routes WHERE org_id=$1 AND factory_project_id=$2
                AND enabled AND on_events ? 'pull_request.merged' FOR SHARE"
        ).bind(org).bind(project).bind(stage).fetch_all(&mut **tx).await?;
        if routes != [Some(true)] {
            return Ok(false);
        }
        let bindings: Vec<(String, bool)> = sqlx::query_as(
            "SELECT id::text,coalesce(role=$4 AND branch=$5 AND session_id=$6 AND thread_id=$7
                AND revoked_at IS NULL AND stop_requested_at IS NULL,false)
             FROM factory_run_bindings WHERE org_id=$1 AND factory_project_id=$2
                AND work_item_id=$3 AND status='active'",
        )
        .bind(org)
        .bind(project)
        .bind(&row.id)
        .bind(role)
        .bind(branch)
        .bind(row.board["sessions"][role]["sessionId"].as_str())
        .bind(row.board["sessions"][role]["threadId"].as_str())
        .fetch_all(&mut **tx)
        .await?;
        let [(binding, true)] = bindings.as_slice() else {
            return Ok(false);
        };
        if !self.locked_bindings.contains(binding) {
            return Ok(false);
        }
        let old = row.board["stages"].take();
        let Some(old) = old.as_array() else {
            return Ok(false);
        };
        let Some(history) = apply_stage_transition(
            row.board["stage_history"].take(),
            old,
            &[json!(stage)],
            DISPATCHER_ACTOR_ID,
            &now.to_rfc3339_opts(SecondsFormat::Millis, true),
        ) else {
            return Ok(false);
        };
        let moved: i32 = sqlx::query_scalar(
            "UPDATE factory_board_items SET stages=jsonb_build_array($5::text),stage_history=$6,
                revision=revision+1, updated_at=$7,changed_at=GREATEST($7,changed_at+interval '1 millisecond')
             WHERE org_id=$1 AND factory_project_id=$2 AND id=$3::uuid AND revision=$4 RETURNING revision"
        ).bind(org).bind(project).bind(&row.id).bind(revision).bind(stage).bind(Json(history)).bind(now)
            .fetch_one(&mut **tx).await?;
        if !revoke_binding(tx, org, project, &row.id, Some(binding)).await? {
            return Ok(false);
        }
        let receipt = json!({
            "status":"accepted","stage":stage,"itemId":row.id,"revision":moved,
            "decisions":[],"transitionId":uuid::Uuid::new_v4().to_string()
        });
        if super::record_result(tx, org, project, &format!("decision:{key}"), &receipt, now)
            .await?
            .is_none()
        {
            return Ok(false);
        }
        let Ok(moved_revision) = u64::try_from(moved) else {
            return Ok(false);
        };
        let message = message_commit(
            &MessageScope {
                org_id: org,
                factory_project_id: project,
                work_item_id: &row.id,
                idempotency_key: &key,
                moved_revision,
                record_actor: Some(&actor),
                event: None,
            },
            Some(TransitionText {
                text: &text,
                role: None,
            }),
            &[ChainLink {
                ingress_id: key.clone(),
                decision_type: "transition".into(),
            }],
        );
        let Some(message) = message else {
            return Ok(false);
        };
        let [delivery] = message.decisions.as_slice() else {
            return Ok(false);
        };
        Ok(record_evaluation(
            tx,
            org,
            project,
            &message.ingress.identity,
            Some((&actor_json, &json!(delivery), &message.causal_chain)),
            Some((&row.id, moved)),
            now,
        )
        .await?
        .is_some())
    }
}
