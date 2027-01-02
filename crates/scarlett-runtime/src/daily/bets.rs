use chrono::{Datelike, NaiveDate, TimeZone};
use scarlett_core::daily::{before, due, reviews::GoalBetScorecard};
use scarlett_core::goals::GoalsFile;
use sqlx::PgPool;

use crate::goals::GoalReadError;

pub(super) async fn scorecards<Z: TimeZone>(pool: &PgPool, file: Option<&GoalsFile>, org_id: &str, project_id: &str, date: NaiveDate, zone: &Z) -> Result<Vec<GoalBetScorecard>, GoalReadError> {
    let Some(file) = file else { return Ok(Vec::new()) };
    let monday = before(date, u64::from(date.weekday().num_days_from_monday()));
    let from = due(before(monday, 7), zone);
    let to = due(monday, zone);
    let rows = sqlx::query_as::<_, (String, chrono::DateTime<chrono::Utc>, i64, i64, i64, i64)>(
        "SELECT objective_id, objective_since, count(*) FILTER (WHERE verdict='confirmed'), count(*) FILTER (WHERE verdict='refuted'), count(*) FILTER (WHERE verdict='inconclusive'), count(*) FILTER (WHERE verdict='partial') FROM (SELECT DISTINCT ON (objective_id, objective_since, work_item_id) objective_id, objective_since, work_item_id, verdict, decided_at FROM public.factory_goal_bet_verdicts WHERE org_id=$1 AND project_id=$2 AND decided_at < $4 ORDER BY objective_id, objective_since, work_item_id, decided_at DESC, id DESC) latest WHERE decided_at >= $3 GROUP BY objective_id, objective_since LIMIT 25"
    ).bind(org_id).bind(project_id).bind(from).bind(to).fetch_all(pool).await?;
    Ok(file.for_project(project_id).filter(|goal| goal.since < to).map(|goal| {
        let (confirmed, refuted, inconclusive, partial) = rows.iter().find(|(id, since, ..)| id == &goal.id && *since == goal.since)
            .map_or((0, 0, 0, 0), |(_, _, confirmed, refuted, inconclusive, partial)| (*confirmed, *refuted, *inconclusive, *partial));
        let total = confirmed + refuted;
        GoalBetScorecard {
            objective_id: goal.id.clone(), title: goal.title.clone(), confirmed, refuted, inconclusive, partial,
            confirmed_percent: (total > 0).then(|| 100.0 * confirmed as f64 / total as f64),
            refuted_percent: (total > 0).then(|| 100.0 * refuted as f64 / total as f64),
            rethink_strategy: refuted >= 2,
        }
    }).collect())
}
