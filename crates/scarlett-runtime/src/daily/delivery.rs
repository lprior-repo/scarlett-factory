use chrono::{DateTime, Utc};
use scarlett_core::daily::merge_flow::{ClassCount, GoalMix, MergeFlow, StationPressure};
use scarlett_core::flow::weekly::Wait;
use scarlett_core::goals::{GoalsFile, PlanningTargets};
use sqlx::{PgPool, types::Json};
use std::collections::BTreeMap;

type Counts = BTreeMap<String, Vec<ClassCount>>;
type Plans = BTreeMap<String, i64>;

pub(super) async fn report(
    pool: &PgPool, org: &str, project: &str, from: DateTime<Utc>, to: DateTime<Utc>,
    goals: Option<&GoalsFile>, waits: Vec<Wait>,
) -> Result<MergeFlow, sqlx::Error> {
    let (Json(mut report), Json(mut mix), Json(mut plans)): (Json<MergeFlow>, Json<Counts>, Json<Plans>) =
        sqlx::query_as(include_str!("delivery.sql")).bind(org).bind(project).bind(from).bind(to).fetch_one(pool).await?;
    if let Some(file) = goals {
        for goal in file.for_project(project).filter(|goal| goal.since < to) {
            report.goal_mix.push(GoalMix {
                objective_id: goal.id.clone(), title: goal.title.clone(),
                targets: goal.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(goal.domain)),
                merged_by_class: mix.remove(&goal.id).unwrap_or_default(),
                planned_merges_last_31_days: plans.remove(&goal.id).unwrap_or_default(),
            });
        }
    }
    let mut stations = BTreeMap::new();
    for row in report.stations.drain(..) {
        stations.insert((row.lane, row.phase), (row.load, 0));
    }
    for wait in waits {
        stations.entry((wait.board, wait.phase)).or_default().1 = wait.wait_ms;
    }
    report.stations.extend(stations.into_iter().map(|((lane, phase), (load, wait_ms))| StationPressure {
        lane, phase, load, wait_ms,
    }));
    Ok(report)
}
