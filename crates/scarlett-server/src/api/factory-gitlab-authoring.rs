use std::collections::HashMap;

use scarlett_core::contracts::{
    factory_dispatch_errors::FailureCode, factory_dispatch_settle::AttemptError,
};
use scarlett_runtime::boards::semantics::board_for_work_item;
use scarlett_runtime::boards::{Board, StoredBoard, board_flow, compile_stored_board};
use scarlett_runtime::pg::factory_dispatch_leases::DeferredDecisionRow;
use scarlett_runtime::processors::{
    phase,
    work_item::{self, WorkItemInput, WorkItemRunBinding},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

use super::super::{
    factory_intake_registry::{load_work_board, registry_snapshot},
    factory_projects::{column_thinking_level, default_model},
    factory_scarlett_api_agent_controller::build_model,
    factory_session_model_policy::Project,
    factory_work_item_wire::card_wire,
};
use super::{OrderError, ProjectReads, delivery};

pub(super) enum Target {
    Inactive,
    Offline,
    Active(Box<Active>),
}

#[derive(sqlx::FromRow)]
struct BoundCard {
    board: Value,
    work: Value,
    sources: Value,
    owner: String,
    metadata: Value,
    #[sqlx(flatten)]
    project: Project,
}

pub(super) struct Active {
    binding: WorkItemRunBinding,
    owner: String,
    resource: String,
    item: Value,
    runtime: Option<(String, String)>,
}

pub(super) async fn work_board(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
) -> Result<Option<(Board, String)>, OrderError> {
    let Some(board) = load_work_board(conn, org, project)
        .await?
        .and_then(|row| serde_json::from_value::<StoredBoard>(row.definition).ok())
        .and_then(|stored| compile_stored_board(&stored, None).ok())
    else {
        return Ok(None);
    };
    let flow = board_flow(&board);
    let Some(role) = flow
        .build_role
        .filter(|_| flow.pull_request_review.is_some())
    else {
        return Ok(None);
    };

    Ok(Some((board, role)))
}

pub(super) async fn target(
    item_id: &str,
    conn: &mut PgConnection,
    storage: &ProjectReads,
    org: &str,
    project: &str,
    branch: &str,
    role: &str,
) -> sqlx::Result<Option<Target>> {
    let bindings = sqlx::query_as::<_, (String, String, String, String, bool)>(
        "SELECT id::text, session_id, thread_id, resource_id,
                branch=$5 AND stop_requested_at IS NULL AND revoked_at IS NULL
             FROM factory_run_bindings WHERE org_id=$1 AND factory_project_id=$2
               AND work_item_id=$3 AND role=$4 AND status='active' LIMIT 2 FOR SHARE",
    )
    .bind(org)
    .bind(project)
    .bind(item_id)
    .bind(role)
    .bind(branch)
    .fetch_all(&mut *conn)
    .await?;
    let [(id, session, thread, resource, true)] = bindings.as_slice() else {
        return Ok(bindings.is_empty().then_some(Target::Inactive));
    };
    if session != thread {
        return Ok(None);
    }
    let row = sqlx::query_as::<_, BoundCard>(
            r#"SELECT to_jsonb(b) AS board, to_jsonb(w) AS work,
                (SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.created_at,src.id),'[]'::jsonb)
                 FROM factory_work_item_sources src WHERE src.work_item_id=b.work_item_id
                 AND src.org_id=b.org_id AND src.factory_project_id=b.factory_project_id) AS sources, s.user_id AS owner,
               t.metadata, p.model_scope, p.model_packs, p.default_model_pack_id, p.default_model_id, p.default_thinking_level
               FROM factory_board_items b
               JOIN factory_projects p ON p.id::text=b.factory_project_id AND p.org_id=b.org_id
               JOIN factory_work_items w ON w.id::text=b.work_item_id
                  AND w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id
               JOIN source_control_sessions s ON s.session_id=$4 AND s.branch=$5
                 AND s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id
               JOIN scarlett_threads t ON t.id=$4 AND t."resourceId"=$6 AND t.metadata->>'factorySessionId'=$4
               WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id=$3::uuid
                 AND $6=CASE WHEN s.visibility='private' THEN s.user_id ELSE s.factory_project_id END
                 AND b.sessions->$7::text @> jsonb_build_object('sessionId',$4::text,'threadId',$4::text,
                     'startedBy',s.user_id,'branch',$5::text)
               FOR SHARE OF s,w FOR UPDATE OF t"#,
        ).bind(org).bind(project).bind(item_id).bind(session)
            .bind(branch).bind(resource).bind(role).fetch_optional(conn).await?;
    let Some(BoundCard {
        board,
        work,
        sources,
        owner,
        metadata,
        project: settings,
    }) = row
    else {
        return Ok(None);
    };
    let Some(live) = storage.sessions.get_session(session) else {
        return Ok((org == "local").then_some(Target::Offline));
    };
    let matches_scope = |key, expected: &str| {
        live.state().value(key).as_ref().and_then(Value::as_str) == Some(expected)
    };
    if live.owner_id() != owner
        || live.resource_id() != resource
        || live.current_thread().is_some_and(|t| t != *thread)
        || !matches_scope("factoryOrgId", org)
        || !matches_scope("factoryProjectId", project)
    {
        return Ok(None);
    }
    let Some(item) = sources
        .as_array()
        .and_then(|src| card_wire(&board, &work, src).ok())
    else {
        return Ok(None);
    };
    let runtime = review_runtime(&item, &metadata, settings);
    Ok(Some(Target::Active(Box::new(Active {
        binding: WorkItemRunBinding {
            id: id.clone(),
            org_id: org.into(),
            work_item_id: item_id.to_owned(),
            session_id: session.clone(),
            thread_id: thread.clone(),
            factory_project_id: project.into(),
            branch: branch.into(),
            active: true,
        },
        owner,
        resource: resource.clone(),
        item,
        runtime,
    }))))
}

fn review_runtime(item: &Value, metadata: &Value, settings: Project) -> Option<(String, String)> {
    scarlett_core::board_engine::factory_contract::has_pull_request(item).then(|| {
        let (packs, level) = settings.packs();
        let default = default_model(&packs);
        let model = metadata["currentModelId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| default?.get("modelId")?.as_str())
            .map(str::to_owned)
            .unwrap_or_else(build_model);
        let thinking = metadata["thinkingLevel"]
            .as_str()
            .or_else(|| default?.get("thinkingLevel")?.as_str())
            .unwrap_or(&level);
        (model, column_thinking_level(Some(thinking)).to_owned())
    })
}

#[derive(sqlx::FromRow)]
struct BoundRun {
    id: String,
    org_id: String,
    factory_project_id: String,
    work_item_id: String,
    role: String,
    branch: String,
    active: bool,
    signaled: bool,
    board: Value,
    work: Value,
    sources: Value,
    metadata: Value,
    #[sqlx(flatten)]
    project: Project,
}

const BOUND_RUN: &str = r#"SELECT r.id::text AS id, r.org_id, r.factory_project_id, r.work_item_id, r.role, r.branch,
        r.status='active' AND r.stop_requested_at IS NULL AND r.revoked_at IS NULL AS active,
        COALESCE(t.metadata::jsonb #> '{scarlett,stateSignals,factory-phase}' IS NOT NULL, false) AS signaled,
        to_jsonb(b) AS board, to_jsonb(w) AS work,
        (SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.created_at,src.id),'[]'::jsonb)
         FROM factory_work_item_sources src WHERE src.work_item_id=b.work_item_id
           AND src.org_id=b.org_id AND src.factory_project_id=b.factory_project_id) AS sources,
        COALESCE(t.metadata::jsonb, '{}'::jsonb) AS metadata,
        p.model_scope, p.model_packs, p.default_model_pack_id, p.default_model_id, p.default_thinking_level
    FROM factory_run_bindings r
    JOIN scarlett_threads t ON t.id=r.thread_id AND t."resourceId"=r.resource_id
    JOIN factory_board_items b ON b.id::text=r.work_item_id
      AND b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id
    JOIN factory_projects p ON p.id::text=b.factory_project_id AND p.org_id=b.org_id
    JOIN factory_work_items w ON w.id::text=b.work_item_id
      AND w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id
    WHERE r.session_id=$1 AND r.thread_id=$2 AND r.resource_id=$3
    ORDER BY r.status='active' DESC, r.created_at DESC, r.id LIMIT 1"#;

#[derive(Debug, thiserror::Error)]
pub(in crate::units) enum RunStateError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error("Factory card state could not be read: {0}")]
    Card(String),
}

pub(in crate::units) async fn append_run_state(
    pool: &PgPool,
    session: &str,
    thread: &str,
    resource: &str,
) -> Result<(), RunStateError> {
    let Some(run) = sqlx::query_as::<_, BoundRun>(BOUND_RUN)
        .bind(session)
        .bind(thread)
        .bind(resource)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(());
    };
    if !run.active && !run.signaled {
        return Ok(());
    }
    let card_error = |error: &dyn std::fmt::Display| RunStateError::Card(error.to_string());
    let sources = run
        .sources
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let item = card_wire(&run.board, &run.work, sources).map_err(|error| card_error(&error))?;
    let registry = registry_snapshot(pool, &run.org_id, &run.factory_project_id)
        .await
        .map_err(|error| card_error(&error))?;
    let key = board_for_work_item(&item);
    let Some(board) = registry
        .work
        .into_iter()
        .chain(registry.stored)
        .find(|board| board.key == key)
        .and_then(|row| serde_json::from_value::<StoredBoard>(row.definition).ok())
        .and_then(|stored| compile_stored_board(&stored, None).ok())
    else {
        return Ok(());
    };
    let runtime = review_runtime(&item, &run.metadata, run.project);
    let active = run
        .active
        .then(|| {
            phase::active_snapshot(
                &board,
                &item,
                &run.id,
                &run.role,
                runtime
                    .as_ref()
                    .map(|(model, level)| (model.as_str(), level.as_str())),
            )
        })
        .flatten();
    let states = if let Some(phase) = active {
        let binding = WorkItemRunBinding {
            id: run.id,
            org_id: run.org_id,
            work_item_id: run.work_item_id,
            session_id: session.to_owned(),
            thread_id: thread.to_owned(),
            factory_project_id: run.factory_project_id,
            branch: run.branch,
            active: true,
        };
        let work = work_item::active_snapshot(
            &HashMap::from([(board.id().to_owned(), board)]),
            &item,
            &binding,
            &WorkItemInput {
                address: None,
                has_base: false,
                previous: None,
                steps: &[],
                public_origin: crate::launch_environment::var("SCARLETT_PUBLIC_URL"),
            },
        )
        .map_err(|error| RunStateError::Card(format!("{error:?}")))?;
        std::iter::once(phase).chain(work).collect::<Vec<_>>()
    } else if run.signaled {
        let moved = item["stages"][0]
            .as_str()
            .and_then(|stage| Some((stage, board.phase(stage)?.name.as_str())));
        vec![phase::ended_snapshot(&run.id, moved)]
    } else {
        return Ok(());
    };
    let mut tx = pool.begin().await?;
    for state in &states {
        delivery::append_state(&mut tx, thread, resource, state).await?;
    }
    tx.commit().await?;
    Ok(())
}

impl Active {
    pub(super) async fn deliver(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        board: Board,
        role: &str,
        decision: &Value,
        source_id: String,
    ) -> sqlx::Result<Option<Value>> {
        let Some(phase) = phase::active_snapshot(
            &board,
            &self.item,
            &self.binding.id,
            role,
            self.runtime
                .as_ref()
                .map(|(model, level)| (model.as_str(), level.as_str())),
        ) else {
            return Ok(None);
        };
        let Ok(Some(work)) = work_item::active_snapshot(
            &HashMap::from([(board.id().to_owned(), board)]),
            &self.item,
            &self.binding,
            &WorkItemInput {
                address: None,
                has_base: false,
                previous: None,
                steps: &[],
                public_origin: None,
            },
        ) else {
            return Ok(None);
        };
        let signal = json!({
            "source":"factory","kind":"rule-message","priority":"high","summary":decision["message"],
            "payload":{"message":decision["message"]},"sourceId":source_id,"dedupeKey":decision["idempotencyKey"]
        });
        let thread = &self.binding.thread_id;
        let content = delivery::deliver_rule(tx, thread, &self.resource, &signal).await?;
        for state in [phase, work] {
            delivery::append_state(tx, thread, &self.resource, &state).await?;
        }
        Ok(Some(content))
    }

    pub(super) async fn respond(
        &self,
        storage: &ProjectReads,
        content: &Value,
    ) -> sqlx::Result<()> {
        delivery::respond_rule(storage, &self.binding, &self.owner, &self.resource, content).await
    }
}

/// Endings of the two follow-ups' idempotency keys.
pub(in crate::units) const COMMENT: &str = ":address-merge-request-comment";
const ASSESSMENT: &str = ":assess-work-completion";

pub(in crate::units) fn is_follow_up(row: &DeferredDecisionRow) -> bool {
    row.decision["type"] == "sendMessage"
        && row.idempotency_key.starts_with("gitlab:")
        && [COMMENT, ASSESSMENT]
            .iter()
            .any(|ending| row.idempotency_key.ends_with(ending))
        && row
            .actor
            .as_ref()
            .is_some_and(|actor| actor["type"] == "gitlab")
}

/// Delivers a queued follow-up. A comment that can no longer be delivered
/// fails, where a person sees it and can retry it: GitLab will not send it
/// again. An assessment that no longer fits the card is dropped.
pub(in crate::units) async fn retry(
    live_runs: &std::sync::Arc<scarlett_runtime::live_sessions::live_runs::LiveRunRegistry>,
    storage: &ProjectReads,
    row: &DeferredDecisionRow,
) -> Result<(), AttemptError> {
    match deliver_follow_up(live_runs, storage, row).await {
        Err(AttemptError::Superseded) => {}
        outcome => return outcome,
    }
    let comment = row.idempotency_key.ends_with(COMMENT);
    tracing::warn!(
        decision_id = %row.id,
        work_item_id = row.work_item_id.as_deref(),
        "GitLab {} not delivered: its card, branch or session changed",
        if comment { "comment" } else { "merge assessment" }
    );
    if !comment {
        return Err(AttemptError::Superseded);
    }
    Err(AttemptError::Failed {
        code: FailureCode::SessionUnavailable,
        rule_rejected_settled: true,
        message: "A GitLab comment was not delivered because the card's run or branch changed. \
                  Read it in GitLab, or start the card's work again and retry."
            .into(),
    })
}

async fn deliver_follow_up(
    live_runs: &std::sync::Arc<scarlett_runtime::live_sessions::live_runs::LiveRunRegistry>,
    storage: &ProjectReads,
    row: &DeferredDecisionRow,
) -> Result<(), AttemptError> {
    let actor = row.actor.as_ref().ok_or(AttemptError::Superseded)?;
    let role = row.decision["role"]
        .as_str()
        .ok_or(AttemptError::Superseded)?;
    let assessment = row.idempotency_key.ends_with(ASSESSMENT);
    let priority_matches = if assessment {
        row.decision
            .get("priority")
            .is_none_or(serde_json::Value::is_null)
    } else {
        row.decision["priority"] == "high"
    };
    if actor["trusted"] != true
        || actor["factoryAuthored"] != false
        || !priority_matches
        || row.decision["idempotencyKey"] != row.idempotency_key
        || row.decision.get("prepareBinding").is_some()
    {
        return Err(AttemptError::Superseded);
    }
    let org = &row.org_id;
    let project = &row.factory_project_id;
    let failed = |err: sqlx::Error| AttemptError::plain(err.to_string());
    let mut tx = storage.pool.begin().await.map_err(failed)?;
    // A comment stays worth reading after the card changes, for example by a
    // push, so only an assessment needs the exact revision. The binding, branch
    // and role are checked for both.
    let Some((id, branch)) = sqlx::query_as::<_, (String,String)>(
        "SELECT b.id::text,b.sessions->$4::text->>'branch'
         FROM factory_deferred_decisions d
         JOIN factory_rule_evaluations e ON e.id::text=d.evaluation_id
         JOIN factory_rule_ingress i ON i.id::text=e.ingress_id AND i.org_id=d.org_id AND i.factory_project_id=d.factory_project_id
         JOIN factory_board_items b ON b.id::text=d.work_item_id AND b.org_id=d.org_id AND b.factory_project_id=d.factory_project_id
         WHERE d.id=$1::uuid AND d.org_id=$2 AND d.factory_project_id=$3 AND d.status='leased'
           AND d.lease_owner=$5 AND d.attempts=$6 AND b.board='work'
           AND i.result->>'itemId'=d.work_item_id
           AND ((d.idempotency_key LIKE 'gitlab:%:assess-work-completion'
                 AND i.result->'revision'=to_jsonb(b.revision-1))
             OR d.idempotency_key NOT LIKE 'gitlab:%:assess-work-completion')
           AND i.result->'decisions'->0=d.decision AND b.sessions->$4::text->>'branch' IS NOT NULL
         FOR UPDATE OF b,d"
    ).bind(&row.id).bind(org).bind(project).bind(role).bind(&row.lease_owner).bind(row.attempts)
        .fetch_optional(&mut *tx).await.map_err(failed)? else {
            return Err(AttemptError::Superseded);
        };
    let target = target(&id, &mut tx, storage, org, project, &branch, role)
        .await
        .map_err(failed)?;
    let active = match target {
        Some(Target::Active(active)) => active,
        Some(Target::Inactive) if assessment => return Ok(()),
        Some(Target::Inactive) => return Err(AttemptError::Superseded),
        Some(Target::Offline) => {
            return Err(AttemptError::Failed {
                code: FailureCode::SessionUnavailable,
                rule_rejected_settled: false,
                message: "Bound Factory session not found.".into(),
            });
        }
        None => return Err(AttemptError::Superseded),
    };
    // The controller turn holds a blocking reservation while it runs or is
    // parked; a follow-up sent into that turn would interleave with it or be
    // dropped. Wait for the thread to go idle instead, without spending an
    // attempt.
    if live_runs
        .blocking_run_on(&active.binding.thread_id)
        .is_some()
    {
        return Err(AttemptError::Postponed {
            available_at_ms: None,
        });
    }
    let delivered = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT FROM scarlett_notifications WHERE "sourceId"=$1 AND source='factory'
            AND kind='rule-message' AND status='delivered' AND "dedupeKey"=$2)"#,
    )
    .bind(&row.id)
    .bind(&row.idempotency_key)
    .fetch_one(&mut *tx)
    .await
    .map_err(failed)?;
    if delivered {
        return Ok(());
    }
    let (board, _) = work_board(&mut tx, org, project)
        .await
        .map_err(|err| AttemptError::plain(err.to_string()))?
        .filter(|(_, build_role)| build_role == role)
        .ok_or(AttemptError::Superseded)?;
    let content = active
        .deliver(&mut tx, board, role, &row.decision, row.id.clone())
        .await
        .map_err(failed)?
        .ok_or(AttemptError::Superseded)?;
    tx.commit().await.map_err(failed)?;
    active.respond(storage, &content).await.map_err(failed)
}
