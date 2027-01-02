use jiff::Timestamp;
use serde::Deserialize;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
pub mod report;

#[derive(Deserialize)]
#[serde(rename_all="camelCase",deny_unknown_fields)]
pub struct Charge {
    work_item_id: String,
    category: String,
    microusd: Option<i64>,
}

pub async fn record_charge(tx:&mut Transaction<'_,Postgres>,org:&str,project:Uuid,actor:&str,charge:Charge) -> Result<Uuid,CostError> {
    if !matches!(charge.category.as_str(),"electricity"|"startup"|"idle rental"|"storage"|"transfer")
        || charge.microusd.is_some_and(|cost| cost<=0) || !valid_text(&charge.work_item_id,256) {
        return Err(CostError::InvalidInput);
    }
    if lock_project(tx,org,project).await? != actor { return Err(CostError::NotOwner); }
    let (item,goal) = item_scope(tx,org,project,&charge.work_item_id).await?.ok_or(CostError::NotFound)?;
    Ok(sqlx::query_scalar("INSERT INTO factory_infrastructure_charges
        (org_id,project_id,event_id,work_item_id,goal_id,recorded_by,category,microusd)
        VALUES($1,$2,gen_random_uuid(),$3,$4,$5,$6,$7) RETURNING event_id")
        .bind(org).bind(project).bind(item).bind(goal).bind(actor).bind(charge.category).bind(charge.microusd)
        .fetch_one(&mut **tx).await?)
}

use super::cost_approvals::{bump_project,lock_project};
use super::cost_control::{CostError, MatchingBudget, Unit, period_bounds, valid_text};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all="camelCase")]
pub enum CallTier { Mid, Smart }

impl CallTier {
    fn label(self) -> &'static str {
        match self { Self::Mid => "mid", Self::Smart => "smart" }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag="node",content="id",rename_all="camelCase")]
pub enum BudgetNode { Owner, Product, Goal(String), WorkItem(String) }

#[derive(Debug, Deserialize)]
#[serde(rename_all="camelCase")]
pub struct DailyLimit {
    #[serde(flatten)]
    pub node: BudgetNode,
    pub tier: CallTier,
    pub limit: i64,
    pub expected_revision: Option<i64>,
}

pub(super) async fn item_scope(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, item: &str,
) -> Result<Option<(String,Option<String>)>, CostError> {
    Ok(sqlx::query_as("SELECT coalesce(work_item_id,id::text),nullif(metadata->>'objectiveId','')
        FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2::uuid::text
         AND (id::text=$3 OR work_item_id=$3) ORDER BY (id::text=$3) DESC,id LIMIT 1")
        .bind(org).bind(project).bind(item).fetch_optional(&mut **tx).await?)
}

pub async fn set_limit(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, actor: &str, input: DailyLimit,
) -> Result<Uuid,CostError> {
    if input.limit<=0 { return Err(CostError::InvalidInput); }
    let owner = lock_project(tx,org,project).await?;
    if actor != owner { return Err(CostError::NotOwner); }
    let (shared,goal,item) = match input.node {
        BudgetNode::Owner => (true,None,None),
        BudgetNode::Product => (false,None,None),
        BudgetNode::Goal(id) if valid_text(&id,256) => (false,Some(id),None),
        BudgetNode::WorkItem(id) if valid_text(&id,256) => {
            let (item,_) = item_scope(tx,org,project,&id).await?.ok_or(CostError::NotFound)?;
            (false,None,Some(item))
        }
        _ => return Err(CostError::InvalidInput),
    };
    let tier = input.tier.label();
    let id = if let Some(revision) = input.expected_revision {
        sqlx::query_scalar::<_,Uuid>("UPDATE factory_cost_budgets SET limit_amount=$8,revision=revision+1,updated_at=clock_timestamp()
            WHERE org_id=$1 AND (project_id=$2 OR owner_scope) AND owner_id=$3 AND owner_scope=$4
             AND goal_id IS NOT DISTINCT FROM $5 AND work_item_id IS NOT DISTINCT FROM $6 AND tier=$7
             AND period='daily' AND unit='calls' AND revision=$9 RETURNING id")
            .bind(org).bind(project).bind(actor).bind(shared).bind(goal).bind(item).bind(tier).bind(input.limit)
            .bind(revision).fetch_optional(&mut **tx).await?
    } else {
        sqlx::query_scalar::<_,Uuid>("INSERT INTO factory_cost_budgets
            (id,org_id,project_id,owner_id,owner_scope,goal_id,work_item_id,tier,period,unit,limit_amount)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7,'daily','calls',$8) ON CONFLICT DO NOTHING RETURNING id")
            .bind(org).bind(project).bind(actor).bind(shared).bind(goal).bind(item).bind(tier).bind(input.limit)
            .fetch_optional(&mut **tx).await?
    }.ok_or(CostError::RevisionConflict)?;
    sqlx::query("INSERT INTO factory_cost_budget_history(budget_id,org_id,project_id,revision,limit_amount,recorded_at)
        SELECT id,org_id,project_id,revision,limit_amount,updated_at FROM factory_cost_budgets
        WHERE org_id=$1 AND (project_id=$2 OR owner_scope) AND owner_id=$3 AND id=$4")
        .bind(org).bind(project).bind(actor).bind(id).execute(&mut **tx).await?;
    bump_project(tx,org,project).await?;
    Ok(id)
}

pub(super) async fn matching(
    tx: &mut Transaction<'_, Postgres>, org: &str, project: Uuid, tier: &str,
    goal: Option<&str>, item: Option<&str>, at: Timestamp,
) -> Result<Vec<MatchingBudget>, CostError> {
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM factory_cost_budgets WHERE org_id=$1 AND project_id=$2 AND tier=$3
          AND ((goal_id IS NOT NULL AND $4::text IS NULL) OR (work_item_id IS NOT NULL AND $5::text IS NULL)))",
    ).bind(org).bind(project).bind(tier).bind(goal).bind(item).fetch_one(&mut **tx).await?;
    if missing { return Err(CostError::EnforcementUnavailable); }
    let rows = sqlx::query_as::<_, (Uuid,String,String,i64)>(
        "SELECT b.id,b.unit,b.period,b.limit_amount FROM factory_cost_budgets b
         WHERE b.org_id=$1 AND b.tier=$3 AND ((b.owner_scope AND b.owner_id=(SELECT created_by FROM projects WHERE org_id=$1 AND id=$2)) OR
           (NOT b.owner_scope AND b.project_id=$2 AND (b.goal_id IS NULL OR b.goal_id=$4)
            AND (b.work_item_id IS NULL OR b.work_item_id=$5))) ORDER BY b.id LIMIT 32 FOR UPDATE OF b",
    ).bind(org).bind(project).bind(tier).bind(goal).bind(item).fetch_all(&mut **tx).await?;
    rows.into_iter().map(|(id,unit,period,limit)| {
        let unit = match unit.as_str() {
            "calls" => Unit::Calls,
            "microUsd" => Unit::Money,
            _ => return Err(CostError::EnforcementUnavailable),
        };
        let (period_from,period_to) = period_bounds(&period,at)?;
        Ok(MatchingBudget { id, unit, period_from, period_to, limit })
    }).collect()
}
