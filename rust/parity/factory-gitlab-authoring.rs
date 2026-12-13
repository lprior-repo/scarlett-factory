use std::collections::HashMap;

use factory_boards::{Board, StoredBoard, board_flow, compile_stored_board};
use factory_live_sessions::live_sessions::LiveSession;
use factory_processors::{
    phase,
    work_item::{self, WorkItemInput, WorkItemRunBinding},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, Postgres, Transaction};

use super::super::{factory_intake_registry::load_work_board, factory_work_item_wire::card_wire};
use super::{BranchOwner, OrderError, ProjectReads, delivery};

pub(super) enum Target {
    Inactive,
    Active(Box<Active>),
}

pub(super) struct Active {
    binding: WorkItemRunBinding,
    owner: String,
    resource: String,
    item: Value,
}

impl BranchOwner {
    pub(super) async fn build_role(
        &self,
        conn: &mut PgConnection,
        org: &str,
        project: &str,
        key: &str,
    ) -> Result<Option<(Board, String)>, OrderError> {
        if self.board != "work" {
            return Ok(None);
        }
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
        let attached = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM factory_work_item_sources s JOIN factory_board_items b
                ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id AND b.work_item_id=s.work_item_id
                WHERE s.org_id=$1 AND s.factory_project_id=$2 AND b.id::text=$3
                AND s.integration_id='gitlab' AND s.source_type='pull-request'
                AND s.external_id IN ($4, 'pull-request:' || $4))",
        )
        .bind(org).bind(project).bind(&self.id).bind(key)
        .fetch_one(conn).await?;
        Ok((!attached).then_some((board, role)))
    }

    pub(super) async fn target(
        &self,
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
        .bind(&self.id)
        .bind(role)
        .bind(branch)
        .fetch_all(&mut *conn)
        .await?;
        let [(id, session, thread, resource, true)] = bindings.as_slice() else {
            return Ok(bindings.is_empty().then_some(Target::Inactive));
        };
        let Some(live) = storage.sessions.get_session(session) else {
            return Ok(None);
        };
        if session != thread
            || live.resource_id() != resource
            || live.is_running()
            || !live.pending_suspensions().is_empty()
            || live.current_thread().is_some_and(|t| t != *thread)
            || live
                .state()
                .value("factoryOrgId")
                .as_ref()
                .and_then(Value::as_str)
                != Some(org)
            || live
                .state()
                .value("factoryProjectId")
                .as_ref()
                .and_then(Value::as_str)
                != Some(project)
        {
            return Ok(None);
        }
        let row = sqlx::query_as::<_,(Value, Value, Value)>(
            r#"SELECT to_jsonb(b), to_jsonb(w),
                (SELECT COALESCE(jsonb_agg(to_jsonb(src) ORDER BY src.created_at,src.id),'[]'::jsonb)
                 FROM factory_work_item_sources src WHERE src.work_item_id=b.work_item_id
                 AND src.org_id=b.org_id AND src.factory_project_id=b.factory_project_id)
               FROM factory_board_items b
               JOIN factory_work_items w ON w.id::text=b.work_item_id
                  AND w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id
               JOIN source_control_sessions s ON s.session_id=$4 AND s.user_id=$5 AND s.branch=$6
                 AND s.org_id=b.org_id AND s.factory_project_id=b.factory_project_id
               JOIN mastra_threads t ON t.id=$4 AND t."resourceId"=$7 AND t.metadata->>'factorySessionId'=$4
               WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id=$3::uuid
                 AND $7=CASE WHEN s.visibility='private' THEN s.user_id ELSE s.factory_project_id END
                 AND b.sessions->$8::text @> jsonb_build_object('sessionId',$4::text,'threadId',$4::text,
                     'startedBy',$5::text,'branch',$6::text)
               FOR SHARE OF s,w FOR UPDATE OF t"#,
        ).bind(org).bind(project).bind(&self.id).bind(session).bind(live.owner_id())
            .bind(branch).bind(resource).bind(role).fetch_optional(conn).await?;
        let Some((board, work, sources)) = row else {
            return Ok(None);
        };
        let Some(item) = sources
            .as_array()
            .and_then(|src| card_wire(&board, &work, src).ok())
        else {
            return Ok(None);
        };
        Ok(Some(Target::Active(Box::new(Active {
            binding: WorkItemRunBinding {
                id: id.clone(),
                org_id: org.into(),
                work_item_id: self.id.clone(),
                session_id: session.clone(),
                thread_id: thread.clone(),
                factory_project_id: project.into(),
                branch: branch.into(),
                active: true,
            },
            owner: live.owner_id().into(),
            resource: resource.clone(),
            item,
        }))))
    }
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
        let Some(phase) = phase::active_snapshot(&board, &self.item, &self.binding.id, role) else {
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
