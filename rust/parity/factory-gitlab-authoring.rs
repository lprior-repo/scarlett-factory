use std::collections::HashMap;

use factory_boards::{Board, StoredBoard, board_flow, compile_stored_board};
use factory_live_sessions::live_sessions::LiveSession;
use factory_processors::{
    phase,
    work_item::{self, WorkItemInput, WorkItemRunBinding},
};
use mastra_contracts::{
    factory_dispatch_errors::FailureCode, factory_dispatch_settle::AttemptError,
};
use mastra_pg::factory_dispatch_leases::DeferredDecisionRow;
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

use super::super::{
    factory_intake_registry::load_work_board,
    factory_mastra_api_agent_controller::build_model,
    factory_projects::{column_thinking_level, default_model},
    factory_session_model_policy::Project,
    factory_work_item_wire::card_wire,
};
use super::{OrderError, ProjectReads, delivery};

const RETRY_BINDING_SQL: &str = r#"SELECT b.id::text,b.sessions->$4::text->>'branch'
    FROM factory_deferred_decisions d
    JOIN factory_rule_evaluations e ON e.id::text=d.evaluation_id
    JOIN factory_rule_ingress i ON i.id::text=e.ingress_id
      AND i.org_id=d.org_id AND i.factory_project_id=d.factory_project_id
    JOIN factory_board_items b ON b.id::text=d.work_item_id
      AND b.org_id=d.org_id AND b.factory_project_id=d.factory_project_id
    LEFT JOIN factory_gitlab_authoring_retries r ON r.decision_id=d.id
      AND r.org_id=d.org_id AND r.factory_project_id=d.factory_project_id
      AND r.evaluation_id=d.evaluation_id AND r.work_item_id=d.work_item_id
      AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision
    WHERE d.id=$1::uuid AND d.org_id=$2 AND d.factory_project_id=$3
      AND b.board='work' AND i.result->>'itemId'=d.work_item_id
      AND ((r.decision_id IS NOT NULL AND r.status='leased' AND r.lease_owner=$5
            AND r.attempts=$6 AND r.tracking_revision=b.revision AND d.status='succeeded')
        OR (r.decision_id IS NULL AND d.status='leased' AND d.lease_owner=$5 AND d.attempts=$6
          AND ((d.idempotency_key LIKE 'gitlab:%:assess-work-completion'
                AND i.result->'revision'=to_jsonb(b.revision-1))
            OR (d.idempotency_key NOT LIKE 'gitlab:%:assess-work-completion'
                AND i.result->'revision'=to_jsonb(b.revision)))))
      AND i.result->'decisions'->0=d.decision
      AND b.sessions->$4::text->>'branch' IS NOT NULL
    FOR UPDATE OF b,d"#;

async fn retry_binding(
    connection: &mut PgConnection,
    id: &str,
    org: &str,
    project: &str,
    role: &str,
    owner: &str,
    attempts: i32,
) -> Result<Option<(String, String)>, sqlx::Error> {
    sqlx::query_as(RETRY_BINDING_SQL)
        .bind(id)
        .bind(org)
        .bind(project)
        .bind(role)
        .bind(owner)
        .bind(attempts)
        .fetch_optional(connection)
        .await
}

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
               JOIN mastra_threads t ON t.id=$4 AND t."resourceId"=$6 AND t.metadata->>'factorySessionId'=$4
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
        || live.is_running()
        || !live.pending_suspensions().is_empty()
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
    let runtime = factory_board_engine::factory_contract::has_pull_request(&item).then(|| {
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
    });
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

pub(in crate::units) fn is_follow_up(row: &DeferredDecisionRow) -> bool {
    row.decision["type"] == "sendMessage"
        && row.idempotency_key.starts_with("gitlab:")
        && (row
            .idempotency_key
            .ends_with(":address-merge-request-comment")
            || row.idempotency_key.ends_with(":assess-work-completion"))
        && row
            .actor
            .as_ref()
            .is_some_and(|actor| actor["type"] == "gitlab")
}

pub(in crate::units) async fn retry(
    storage: &ProjectReads,
    row: &DeferredDecisionRow,
) -> Result<(), AttemptError> {
    let actor = row.actor.as_ref().ok_or(AttemptError::Superseded)?;
    let role = row.decision["role"]
        .as_str()
        .ok_or(AttemptError::Superseded)?;
    let assessment = row.idempotency_key.ends_with(":assess-work-completion");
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
    let Some(owner) = row.lease_owner.as_deref() else {
        return Err(AttemptError::Superseded);
    };
    let Some((id, branch)) =
        retry_binding(&mut tx, &row.id, org, project, role, owner, row.attempts)
            .await
            .map_err(failed)?
    else {
        return Err(AttemptError::Superseded);
    };
    let target = target(&id, &mut tx, storage, org, project, &branch, role)
        .await
        .map_err(failed)?;
    let active = match target {
        Some(Target::Active(active)) => active,
        Some(Target::Inactive) => return Ok(()),
        Some(Target::Offline) => {
            return Err(AttemptError::Failed {
                code: FailureCode::SessionUnavailable,
                rule_rejected_settled: false,
                message: "Bound Factory session not found.".into(),
            });
        }
        None => return Err(AttemptError::Superseded),
    };
    let delivered = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS(SELECT FROM mastra_notifications WHERE "sourceId"=$1 AND source='factory'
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

#[cfg(test)]
mod tests {
    use super::retry_binding;
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn no_op_retry_requires_the_exact_unmodified_board_revision()
    -> Result<(), Box<dyn std::error::Error>> {
        let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(&database.url())
            .await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let decision_id = "7e000000-0000-4000-8000-000000000001";
        let evaluation_id = "7e000000-0000-4000-8000-000000000002";
        let ingress_id = "7e000000-0000-4000-8000-000000000003";
        let board_id = "7e000000-0000-4000-8000-000000000004";
        let decision = serde_json::json!({
            "type":"sendMessage",
            "role":"work",
            "idempotencyKey":"gitlab:99:assess-work-completion"
        });
        sqlx::query(
            "INSERT INTO factory_rule_ingress (id,org_id,factory_project_id,identity,result,created_at) \
             VALUES ($1::uuid,'local','project','delivery',$2,now())",
        )
        .bind(ingress_id)
        .bind(serde_json::json!({"status":"accepted","itemId":board_id,"revision":7,"decisions":[decision]}))
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_rule_evaluations (id,ingress_id,created_at) VALUES ($1::uuid,$2,now())",
        )
        .bind(evaluation_id)
        .bind(ingress_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_deferred_decisions \
             (id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,causal_chain,actor,decision,status,attempts,available_at,completed_at,created_at,updated_at) \
             VALUES ($1::uuid,'local','project',$2,$4,'gitlab:99:assess-work-completion','[]', \
               '{\"type\":\"gitlab\",\"trusted\":true,\"factoryAuthored\":false}',$3,'succeeded',1,now(),now(),now(),now())",
        )
        .bind(decision_id)
        .bind(evaluation_id)
        .bind(&decision)
        .bind(board_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_board_items \
             (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,revision,created_by,created_at,updated_at) \
             VALUES ($1::uuid,'local','project','item','work','[]','[]',\
               '{\"work\":{\"branch\":\"feature\"}}',7,'factory',now(),now())",
        )
        .bind(board_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO factory_gitlab_authoring_retries \
             (decision_id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,decision,tracking_revision,status,attempts,available_at,lease_owner,lease_expires_at,created_at,updated_at) \
             VALUES ($1::uuid,'local','project',$2,$4,'gitlab:99:assess-work-completion',$3,7,'leased',1,now(),'worker',now()+interval '1 minute',now(),now())",
        )
        .bind(decision_id)
        .bind(evaluation_id)
        .bind(&decision)
        .bind(board_id)
        .execute(&pool)
        .await?;

        let mut tx = pool.begin().await?;
        assert_eq!(
            retry_binding(
                &mut tx,
                decision_id,
                "local",
                "project",
                "work",
                "worker",
                1
            )
            .await?,
            Some((board_id.to_owned(), "feature".to_owned()))
        );
        sqlx::query("UPDATE factory_board_items SET revision=revision+1 WHERE id=$1::uuid")
            .bind(board_id)
            .execute(&mut *tx)
            .await?;
        assert!(
            retry_binding(
                &mut tx,
                decision_id,
                "local",
                "project",
                "work",
                "worker",
                1
            )
            .await?
            .is_none()
        );
        tx.rollback().await?;
        Ok(())
    }
}
