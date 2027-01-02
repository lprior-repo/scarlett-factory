use super::{CostError, lock_project};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Decision {
    Accept,
    Reject,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Review {
    pub proposal_id: Uuid,
    pub revision: i64,
    pub decision: Decision,
}

pub async fn decide(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, actor: &str, input: Review,
) -> Result<Value, CostError> {
    if lock_project(tx, org, project).await? != actor {
        return Err(CostError::NotOwner);
    }
    let decision = match input.decision {
        Decision::Accept => "accepted",
        Decision::Reject => "rejected",
    };
    let project = project.to_string();
    let (status, revision, by, stale): (String, i64, Option<String>, bool) = sqlx::query_as(
        "SELECT m.decision,m.revision,m.decided_by,EXISTS (
            SELECT 1 FROM factory_monthly_routing newer WHERE newer.org_id=m.org_id AND newer.project_id=m.project_id
              AND newer.task_type=m.task_type AND newer.repo_area=m.repo_area AND newer.difficulty=m.difficulty
              AND newer.month_end>m.month_end AND newer.period_start IS NOT NULL)
         FROM factory_monthly_routing m WHERE org_id=$1 AND project_id=$2 AND proposal_id=$3
           AND period_start IS NOT NULL AND month_end<=now() FOR UPDATE OF m",
    ).bind(org).bind(&project).bind(input.proposal_id).fetch_optional(&mut **tx).await?
        .ok_or(CostError::NotFound)?;
    if status == decision && by.as_deref() == Some(actor) && input.revision.checked_add(1) == Some(revision) {
        return Ok(json!({"decision":decision,"revision":revision}));
    }
    if status != "pending" {
        return Err(CostError::AlreadyDecided);
    }
    if revision != input.revision || stale {
        return Err(CostError::RevisionConflict);
    }
    let revision: i64 = sqlx::query_scalar(
        "UPDATE factory_monthly_routing SET decision=$4,decided_by=$5,decided_at=now(),revision=revision+1
         WHERE org_id=$1 AND project_id=$2 AND proposal_id=$3 RETURNING revision",
    ).bind(org).bind(project).bind(input.proposal_id).bind(decision).bind(actor).fetch_one(&mut **tx).await?;
    Ok(json!({"decision":decision,"revision":revision}))
}

pub async fn snapshot(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, actor: &str, before: Option<i64>,
) -> Result<Value, CostError> {
    let owner: bool = sqlx::query_scalar("SELECT created_by=$3 FROM projects WHERE org_id=$1 AND id=$2")
        .bind(org).bind(project).bind(actor).fetch_optional(&mut **tx).await?.ok_or(CostError::NotFound)?;
    let project = project.to_string();
    let proposals: Vec<Value> = sqlx::query_scalar(
        "WITH latest AS (SELECT DISTINCT ON (task_type,repo_area,difficulty) * FROM factory_monthly_routing
         WHERE org_id=$1 AND project_id=$2 AND period_start IS NOT NULL AND month_end<=now()
         ORDER BY task_type,repo_area,difficulty,month_end DESC)
         SELECT jsonb_build_object('proposalId',proposal_id,'revision',revision,'taskType',task_type,'area',repo_area,
            'difficulty',difficulty,'from',period_start,'to',month_end,'incumbent',incumbent,'proposed',starting_tier,
            'comparisons',comparisons,'decision',decision,'decidedBy',decided_by)
         FROM latest ORDER BY (decision='pending') DESC,month_end DESC,proposal_id LIMIT 100",
    ).bind(org).bind(&project).fetch_all(&mut **tx).await?;
    let mut history: Vec<Value> = sqlx::query_scalar(
        "WITH starts AS (SELECT id,at,run_id,work_item_id,role,attempt,detail,model FROM scarlett.event
         WHERE org_id=$1 AND factory_project_id=$2 AND kind='run_start' AND ($3::bigint IS NULL OR id<$3)
         ORDER BY id DESC LIMIT 51)
         SELECT jsonb_build_object('id',e.id,'at',e.at,'runId',e.run_id,'item',COALESCE(b.work_item_id,e.work_item_id),
            'title',left(w.title,160),'role',e.role,'attempt',e.attempt,'tier',e.detail->>'routeTier','model',e.model,
            'reason',COALESCE(e.detail->>'reason',e.detail->>'tier','unrecorded'),'outcome',f.outcome,'failure',f.failure_class,
            'costUsd',f.cost_usd,'escalation',s.cause,'clause',s.failed_clause,'contract',s.contract_version,
            'landing',l.landing_tier,'tries',l.attempts,'totalUsd',l.cost_usd,'complete',l.costs_complete)
         FROM starts e LEFT JOIN scarlett.event f ON f.org_id=$1 AND f.factory_project_id=$2
            AND f.run_id=e.run_id AND f.work_item_id=e.work_item_id AND f.role=e.role AND f.kind='run_end'
         LEFT JOIN factory_station_escalations s ON s.org_id=$1 AND s.project_id=$2 AND s.run_id=e.run_id
            AND s.work_item_id=e.work_item_id AND s.role=e.role
         LEFT JOIN factory_board_items b ON b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=e.work_item_id
         LEFT JOIN factory_work_items w ON w.org_id=$1 AND w.factory_project_id=$2 AND w.id::text=b.work_item_id
         LEFT JOIN LATERAL (SELECT landing_tier,attempts,cost_usd,costs_complete FROM factory_work_item_landings
            WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=COALESCE(b.work_item_id,e.work_item_id)
            ORDER BY landed_at DESC,run_id LIMIT 1) l ON true ORDER BY e.id DESC",
    ).bind(org).bind(project).bind(before).fetch_all(&mut **tx).await?;
    let more = history.len() > 50;
    history.truncate(50);
    let next = history.last().filter(|_| more).and_then(|last| last["id"].as_i64());
    Ok(json!({"canManage":owner,"proposals":proposals,"history":history,"before":next}))
}
