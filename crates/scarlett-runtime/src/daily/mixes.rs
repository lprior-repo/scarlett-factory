use chrono::{DateTime, Utc};
use scarlett_core::daily::DailyWorkMix;
use scarlett_core::goals::{GoalsFile, PlanningCycle, PlanningTargets};
use sqlx::PgPool;

pub(super) async fn report(
    pool: &PgPool,
    file: Option<&GoalsFile>,
    org_id: &str,
    project_id: &str,
    to: DateTime<Utc>,
) -> Result<Vec<DailyWorkMix>, sqlx::Error> {
    let Some(file) = file else { return Ok(Vec::new()) };
    let mut reports = Vec::new();
    for objective in file.for_project(project_id).filter(|objective| objective.since < to) {
        let targets = objective.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(objective.domain));
        let start = match targets.cycle {
            PlanningCycle::Weekly => to.checked_sub_signed(chrono::Duration::days(7)),
            PlanningCycle::Monthly => to.checked_sub_months(chrono::Months::new(1)),
        };
        let Some(start) = start else { continue };
        let from = start.max(objective.since);
        let rows: Vec<(String, i64)> = sqlx::query_as(
            "SELECT b.metadata->>'flowItem', count(*)::bigint FROM factory_board_items b \
             WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'objectiveId'=$3 \
             AND b.metadata->>'flowItem' IN ('feature','defect','risk','debt') \
             AND EXISTS (SELECT 1 FROM jsonb_array_elements(b.stage_history) s \
               WHERE s->>'stage'='done' AND scarlett.try_timestamptz(s->>'enteredAt') >= $4 \
                 AND scarlett.try_timestamptz(s->>'enteredAt') < $5) \
             AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t \
               WHERE t.id=b.id AND t.org_id=b.org_id AND t.factory_project_id=b.factory_project_id) \
             GROUP BY b.metadata->>'flowItem'"
        ).bind(org_id).bind(project_id).bind(&objective.id).bind(from).bind(to).fetch_all(pool).await?;
        let counts = rows.into_iter().collect();
        reports.push(DailyWorkMix { objective_id: objective.id.clone(), title: objective.title.clone(), from, to, targets, counts });
    }
    Ok(reports)
}

pub(super) async fn monthly<Z: chrono::TimeZone>(
    pool: &PgPool, file: Option<&GoalsFile>, org_id: &str, project_id: &str,
    date: chrono::NaiveDate, zone: &Z,
) -> Result<Vec<scarlett_core::daily::reviews::MonthlyDistribution>, sqlx::Error> {
    use chrono::Datelike;
    use scarlett_core::daily::{due, reviews::MonthlyDistribution};
    let Some(file) = file else { return Ok(Vec::new()) };
    let Some(to_date) = date.with_day(1) else { return Ok(Vec::new()) };
    let Some(from_date) = to_date.pred_opt().and_then(|day| day.with_day(1)) else { return Ok(Vec::new()) };
    let Some(prior_date) = from_date.pred_opt().and_then(|day| day.with_day(1)) else { return Ok(Vec::new()) };
    let (prior, from, to) = (due(prior_date, zone), due(from_date, zone), due(to_date, zone));
    let mut reports = Vec::new();
    for objective in file.for_project(project_id).filter(|goal| goal.since < to) {
        let rows: Vec<(Option<String>, Option<String>, bool, i64)> = sqlx::query_as(
            "SELECT b.metadata->>'flowItem', b.metadata->>'planType', (first_done.at >= $4), count(*)::bigint FROM factory_board_items b CROSS JOIN LATERAL (SELECT min((s->>'enteredAt')::timestamptz) AS at FROM jsonb_array_elements(b.stage_history) s WHERE s->>'stage'='done') first_done WHERE b.org_id=$1 AND b.factory_project_id=$2 AND b.metadata->>'objectiveId'=$3 AND first_done.at >= $5 AND first_done.at < $6 AND first_done.at >= $7 AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id=b.id AND t.org_id=b.org_id AND t.factory_project_id=b.factory_project_id) GROUP BY 1,2,3"
        ).bind(org_id).bind(project_id).bind(&objective.id).bind(from).bind(prior).bind(to).bind(objective.since).fetch_all(pool).await?;
        let mut flow_counts = std::collections::BTreeMap::new();
        let mut plan_counts = std::collections::BTreeMap::new();
        let mut previous_plan_counts = std::collections::BTreeMap::new();
        for (flow, plan, current, count) in rows {
            if current {
                if let Some(flow) = flow.filter(|value| matches!(value.as_str(), "feature" | "defect" | "risk" | "debt")) {
                    *flow_counts.entry(flow).or_insert(0) += count;
                }
            }
            if let Some(plan) = plan.filter(|value| matches!(value.as_str(), "planned" | "unplanned")) {
                let counts = if current { &mut plan_counts } else { &mut previous_plan_counts };
                *counts.entry(plan).or_insert(0) += count;
            }
        }
        reports.push(MonthlyDistribution {
            objective_id: objective.id.clone(), title: objective.title.clone(), from, to,
            targets: objective.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(objective.domain)),
            flow_counts, plan_counts, previous_plan_counts,
        });
    }
    Ok(reports)
}
