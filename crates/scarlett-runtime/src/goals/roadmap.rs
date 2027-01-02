use std::path::Path;
use chrono::Utc;
use scarlett_core::goals::{GoalsFile, Metric, Objective, PlanningCycle, PlanningTargets};
use scarlett_core::goals::roadmap::{RoadmapCommand, RoadmapGoal, RoadmapItem, RoadmapReport};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, types::Json};
use super::GoalReadError;

mod changes;
mod signals;
pub(super) use signals::{collect, observe};

#[derive(Debug, thiserror::Error)]
pub enum RoadmapError {
    #[error("The roadmap changed. Refresh and review the latest proposal.")]
    Stale,
    #[error("Only the project owner can approve or cancel a proposal.")]
    Forbidden,
    #[error("This would exceed measured or configured capacity. Defer an item or explicitly add capacity.")]
    Capacity,
    #[error("Invalid proposal, dependency order, or work already started.")]
    Invalid,
    #[error("Goals are unavailable.")]
    Goals(#[from] GoalReadError),
    #[error("Roadmap storage is unavailable.")]
    Store(#[from] sqlx::Error),
    #[error("Roadmap data is invalid.")]
    Data(#[from] serde_json::Error),
}

pub struct Scope<'a> {
    pub org: &'a str,
    pub project: &'a str,
    pub actor: &'a str,
    pub human: bool,
}

struct Config {
    file: GoalsFile,
    hash: String,
}

async fn config(path: &Path, project: &str) -> Result<Config, RoadmapError> {
    let bytes = super::goal_bytes(path).await?;
    let file = GoalsFile::parse(&bytes).map_err(GoalReadError::from)?;
    let value: Value = serde_json::from_slice(&bytes)?;
    let objectives: Vec<_> = value["objectives"].as_array().into_iter().flatten()
        .filter(|goal| goal["factory_project_id"] == project).collect();
    let input = serde_json::to_vec(&(objectives, file.improvement_share_percent, &value["project_performance_budgets"][project]))?;
    Ok(Config { file, hash: blake3::hash(&input).to_hex().to_string() })
}

pub async fn review(pool: &PgPool, path: &Path, scope: Scope<'_>, command: Option<RoadmapCommand>) -> Result<RoadmapReport, RoadmapError> {
    let mut tx = pool.begin().await?;
    let (org,project,actor,human) = (scope.org,scope.project,scope.actor,scope.human);
    if command.is_some() {
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended(jsonb_build_array('roadmap'::text,$1::text,$2::text)::text,0))")
            .bind(org).bind(project).execute(&mut *tx).await?;
    }
    let owner = human && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT 1 FROM projects WHERE org_id=$1 AND id::text=$2 AND created_by=$3)")
        .bind(org).bind(project).bind(actor).fetch_one(&mut *tx).await?;
    let cfg = config(path, project).await?;
    let mut report = snapshot(&mut tx, &scope, &cfg, owner).await?;
    if let Some(command) = command {
        changes::apply(&mut tx, &scope, &cfg, &report, command).await?;
        report = snapshot(&mut tx, &scope, &cfg, owner).await?;
    }
    tx.commit().await?;
    Ok(report)
}

const ITEMS: &str = "SELECT jsonb_build_object(
    'id',r.id,'cardId',r.card_id,'objectiveId',r.objective_id,'keyResultId',r.key_result_id,
    'hypothesis',r.hypothesis,'expectedDelta',r.expected_delta,'flowItem',r.flow_item,'planType',r.plan_type,
    'position',r.position,'dependencies',r.dependencies,'risk',r.risk,'state',r.state,'proposedBy',r.proposed_by,
    'approvedBy',r.approved_by,'createdAt',r.created_at,'workItemId',b.work_item_id,'title',w.title,
    'started',factory_roadmap_started($1,$2,r.card_id,b.work_item_id), 'merged',false,
    'needsReview',r.state='proposed' OR r.approved_goal IS DISTINCT FROM $3::text OR
        r.approved_budget IS DISTINCT FROM factory_roadmap_budget($1,$2,r.objective_id),
    'waitingOn',factory_roadmap_waiting($1,$2,r.dependencies),'size',coalesce(b.metadata->>'size','small'))
    FROM factory_roadmap_items r JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.id::text=r.card_id
    JOIN factory_work_items w ON w.org_id=b.org_id AND w.factory_project_id=b.factory_project_id AND w.id::text=b.work_item_id
    WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.state IN ('proposed','approved')
      AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id=$1 AND t.factory_project_id=$2 AND t.id=b.id)
      AND NOT EXISTS (SELECT 1 FROM factory_work_item_landings l WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.work_item_id IN (b.work_item_id,b.id::text))
    ORDER BY r.position,r.created_at,r.id LIMIT 100";

pub(crate) async fn approved(conn: &mut PgConnection, org: &str, project: &str, card: &str, path: &Path) -> sqlx::Result<bool> {
    let installed: bool = sqlx::query_scalar("SELECT to_regclass('public.factory_roadmap_items') IS NOT NULL").fetch_one(&mut *conn).await?;
    if !installed { return Ok(true); }
    let cfg = config(path,project).await.map_err(|_| sqlx::Error::Protocol("Roadmap goals unavailable".into()))?;
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_board_items b LEFT JOIN factory_roadmap_items r
        ON r.org_id=b.org_id AND r.factory_project_id=b.factory_project_id AND r.card_id=b.id::text
        WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.id::text=$3 AND (
          factory_roadmap_started($1,$2,$3,b.work_item_id) OR (r.state='approved' AND r.approved_goal=$4)))")
        .bind(org).bind(project).bind(card).bind(cfg.hash).fetch_one(conn).await
}

async fn snapshot(conn: &mut PgConnection, scope: &Scope<'_>, cfg: &Config, owner: bool) -> Result<RoadmapReport, RoadmapError> {
    let (org, project) = (scope.org, scope.project);
    let rows: Vec<Json<RoadmapItem>> = sqlx::query_scalar(ITEMS).bind(org).bind(project).bind(&cfg.hash).fetch_all(&mut *conn).await?;
    let items: Vec<_> = rows.into_iter().map(|Json(item)| item).collect();
    let mut goals = Vec::new();
    for goal in cfg.file.for_project(project).filter(|g| g.since <= Utc::now()) {
        goals.push(summary(conn,scope,goal).await?);
    }
    let activity = sqlx::query_scalar("SELECT message FROM (
        SELECT e.created_at,concat(e.actor, ' ', e.action, ' ',coalesce(w.title,r.card_id),
            CASE WHEN e.action='reordered' THEN concat(' from ',e.before_value->>'position',' to ',e.after_value->>'position') END,
            CASE WHEN e.action='approved' AND e.after_value->>'capacity_override' IS NOT NULL THEN concat(' · capacity ',e.after_value->>'capacity_override') END) AS message
          FROM factory_roadmap_events e JOIN factory_roadmap_items r ON r.org_id=e.org_id AND r.factory_project_id=e.factory_project_id AND r.id=e.roadmap_id
          LEFT JOIN factory_board_items b ON b.org_id=e.org_id AND b.factory_project_id=e.factory_project_id AND b.id::text=r.card_id
          LEFT JOIN factory_work_items w ON w.org_id=e.org_id AND w.factory_project_id=e.factory_project_id AND w.id::text=b.work_item_id
          WHERE e.org_id=$1 AND e.factory_project_id=$2
        UNION ALL SELECT created_at,concat('Replanned: ',replace(reason,'_',' '),' · ',source_key::jsonb->>0,' / ',source_key::jsonb->>1)
          FROM factory_roadmap_replans WHERE org_id=$1 AND factory_project_id=$2
        ) history ORDER BY created_at DESC,message LIMIT 20")
        .bind(org).bind(project).fetch_all(&mut *conn).await?;
    let revision = blake3::hash(&serde_json::to_vec(&(&cfg.hash,&items,&goals))?).to_hex().to_string();
    Ok(RoadmapReport { items, goals, activity, revision, can_approve: owner })
}

async fn summary(conn: &mut PgConnection, scope: &Scope<'_>, goal: &Objective) -> Result<RoadmapGoal, RoadmapError> {
    let targets = goal.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(goal.domain));
    let cycle = match targets.cycle { PlanningCycle::Weekly => "week", PlanningCycle::Monthly => "month" };
    let (org,project) = (scope.org,scope.project);
    let (limits, approved, previous_merges): (Value,i64,i64) = sqlx::query_as("WITH bounds AS (
        SELECT date_trunc($4,now(),'UTC') AS start_at)
        SELECT factory_roadmap_budget($1,$2,$3),
        (SELECT count(*) FROM factory_roadmap_items r JOIN factory_board_items b ON b.org_id=r.org_id AND b.factory_project_id=r.factory_project_id AND b.id::text=r.card_id
          WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.objective_id=$3 AND r.state='approved'
          AND NOT EXISTS (SELECT 1 FROM factory_work_item_landings l WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.work_item_id IN (b.work_item_id,b.id::text) AND l.landed_at < start_at)),
        (SELECT count(DISTINCT l.work_item_id) FROM factory_work_item_landings l WHERE l.org_id=$1 AND l.factory_project_id=$2
          AND l.landed_at >= start_at - CASE WHEN $4='week' THEN interval '7 days' ELSE interval '1 month' END AND l.landed_at < start_at
          AND EXISTS (SELECT 1 FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND l.work_item_id IN (b.id::text,b.work_item_id) AND b.metadata->>'objectiveId'=$3))
        FROM bounds").bind(org).bind(project).bind(&goal.id).bind(cycle).fetch_one(&mut *conn).await?;
    let counts: Vec<(String,String,i64)> = sqlx::query_as("WITH bounds AS (SELECT greatest(date_trunc($4,now(),'UTC'),$5::timestamptz) AS start_at),
        cards AS (SELECT DISTINCT ON (b.work_item_id) b.work_item_id,b.id,b.created_at,b.metadata->>'planType' AS plan,
          CASE b.metadata->>'flowItem' WHEN 'improvement' THEN 'debt' ELSE b.metadata->>'flowItem' END AS flow
          FROM factory_board_items b WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'objectiveId'=$3
          AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.org_id=$1 AND t.factory_project_id=$2 AND t.id=b.id)
          ORDER BY b.work_item_id,b.created_at,b.id)
        SELECT 'flow',flow,count(*) FROM cards c CROSS JOIN bounds WHERE flow IN ('feature','defect','risk','debt')
          AND EXISTS(SELECT 1 FROM factory_work_item_landings l WHERE l.org_id=$1 AND l.factory_project_id=$2 AND l.work_item_id IN (c.id::text,c.work_item_id) AND l.landed_at >= start_at AND l.landed_at <= now()) GROUP BY flow
        UNION ALL SELECT 'plan',plan,count(*) FROM cards CROSS JOIN bounds WHERE created_at >= start_at AND created_at <= now()
          AND plan IN ('planned','unplanned','canceled','aged') GROUP BY plan LIMIT 8")
        .bind(org).bind(project).bind(&goal.id).bind(cycle).bind(goal.since).fetch_all(&mut *conn).await?;
    let mut merged_counts = std::collections::BTreeMap::new();
    let mut plan_counts = std::collections::BTreeMap::new();
    for (kind,name,count) in counts {
        if kind == "flow" { merged_counts.insert(name,count); } else { plan_counts.insert(name,count); }
    }
    let capacity = goal.planning_capacity.map_or(previous_merges, |limit| previous_merges.min(i64::from(limit)));
    Ok(RoadmapGoal {
        id:goal.id.clone(),title:goal.title.clone(),owner:goal.owner.clone(),targets,inputs:goal.planning_inputs.clone(),budget_share:goal.budget_share,
        keys:goal.key_results.iter().filter(|k| k.metric != Metric::HumanJudgment).map(|k| k.id.clone()).collect(),
        limits,capacity,approved,previous_merges,merged_counts,plan_counts,
    })
}
