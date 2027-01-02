mod assessment;
mod improvement_decisions;
pub use improvement_decisions::record_improvement_decision;
mod candidates;
pub use assessment::record_assessment;
use std::path::Path;

use chrono::{DateTime, Utc};
use scarlett_core::goals::{
    CardPublishes, GoalReport, GoalRuns, GoalsError, GoalsFile, GoalsReport, ImprovementReview,
    KeyResultReport, Metric, PlanningTargets,
};
use sqlx::PgPool;
use tokio::io::AsyncReadExt;

pub const GOALS_FILE_ENV: &str = "SCARLETT_GOALS_FILE";
const MAX_FILE_BYTES: u64 = 64 * 1024;

#[derive(Debug, thiserror::Error)]
pub enum GoalReadError {
    #[error("the goals file could not be read: {0}")]
    File(#[from] std::io::Error),
    #[error("the goals file is larger than 64 KiB")]
    TooLarge,
    #[error(transparent)]
    Goals(#[from] GoalsError),
    #[error("goal progress could not be read")]
    Store(#[from] sqlx::Error),
    #[error("goal progress returned an impossible count")]
    Count,
    #[error("invalid goal assessment")]
    InvalidAssessment,
}

/// Audit rows and run events both name a card by its board item id. A publish
/// only counts once the run that published has a matching recorded end before
/// the reporting cutoff. A run with no recorded end counts as a failure.
const CARD_PUBLISHES_SQL: &str = "WITH params AS ( \
  SELECT COALESCE($4::timestamptz, CURRENT_TIMESTAMP) AS cutoff \
), started AS ( \
  SELECT work_item_id, min(at) AS at FROM scarlett.event, params \
  WHERE kind = 'run_start' AND work_item_id IS NOT NULL AND org_id = $1 AND factory_project_id = $2 \
    AND at < params.cutoff \
  GROUP BY work_item_id HAVING min(at) >= $3 \
), published AS ( \
  SELECT s.work_item_id, min(p.at) AS at FROM started s \
  JOIN scarlett.event p ON p.kind = 'publish' AND p.org_id = $1 AND p.factory_project_id = $2 \
    AND p.work_item_id = s.work_item_id AND p.at >= s.at \
  JOIN scarlett.event e ON e.kind = 'run_end' \
    AND e.org_id = p.org_id AND e.factory_project_id = p.factory_project_id \
    AND e.work_item_id = p.work_item_id AND e.run_id = p.run_id \
    AND e.at >= p.at \
  CROSS JOIN params \
  WHERE p.at < params.cutoff AND e.at < params.cutoff \
  GROUP BY s.work_item_id \
), cards AS ( \
  SELECT p.at IS NOT NULL AS published, EXISTS ( \
    SELECT 1 FROM audit_events a \
    WHERE a.org_id = $1 AND a.factory_project_id = $2 AND a.actor_type = 'human' \
      AND a.occurred_at > s.at AND a.occurred_at <= p.at \
      AND a.targets @> jsonb_build_array(jsonb_build_object('type', 'work_item', 'id', s.work_item_id)) \
  ) AS helped \
  FROM started s LEFT JOIN published p USING (work_item_id) \
) \
SELECT count(*), count(*) FILTER (WHERE published), count(*) FILTER (WHERE published AND NOT helped) \
FROM cards";

/// `until` leaves out everything from that moment on; `None` counts up to now.
pub async fn card_publishes(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
) -> Result<CardPublishes, GoalReadError> {
    let (started, published, unaided): (i64, i64, i64) = sqlx::query_as(CARD_PUBLISHES_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(since)
        .bind(until)
        .fetch_one(pool)
        .await?;
    let count = |value: i64| u64::try_from(value).map_err(|_| GoalReadError::Count);
    Ok(CardPublishes {
        started: count(started)?,
        published: count(published)?,
        unaided: count(unaided)?,
    })
}

async fn finished_runs(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
) -> Result<GoalRuns, GoalReadError> {
    let (finished, successful): (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE outcome = 'complete') FROM scarlett.event \
         WHERE org_id = $1 AND factory_project_id = $2 AND kind = 'run_end' \
           AND at >= $3 AND at < COALESCE($4, CURRENT_TIMESTAMP)",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(since)
    .bind(until)
    .fetch_one(pool)
    .await?;
    let count = |value| u64::try_from(value).map_err(|_| GoalReadError::Count);
    Ok(GoalRuns {
        finished: count(finished)?,
        successful: count(successful)?,
    })
}

pub(crate) async fn load(path: &Path) -> Result<GoalsFile, GoalReadError> {
    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(GoalReadError::TooLarge);
    }
    Ok(GoalsFile::parse(&bytes)?)
}

pub async fn variant_allowed(path: &Path, project_id: &str, goal_id: &str) -> Result<bool, GoalReadError> {
    let goals = load(path).await?;
    Ok(goals.for_project(project_id).any(|goal| {
        goal.id == goal_id && (goal.uncertain || goal.domain == scarlett_types::Domain::Incubation)
    }))
}

/// Reads the file on every call, so an edited goal shows without a restart.
pub async fn report(
    pool: &PgPool,
    path: &Path,
    org_id: &str,
    project_id: &str,
) -> Result<GoalsReport, GoalReadError> {
    measure(pool, &load(path).await?, org_id, project_id, None).await
}

pub(crate) async fn measure(
    pool: &PgPool,
    file: &GoalsFile,
    org_id: &str,
    project_id: &str,
    until: Option<DateTime<Utc>>,
) -> Result<GoalsReport, GoalReadError> {
    let mut goals = Vec::new();
    for objective in file.for_project(project_id) {
        let key_results = measure_results(pool, objective, org_id, project_id, until).await?;
        let improvement = objective.improvement.as_ref().map(|metrics| {
            ImprovementReview::from_results(metrics, &key_results)
        });
        let planning = PlanningTargets::for_domain(objective.domain);
        let candidate_plan = match (until, objective.planning_capacity) {
            (None, Some(capacity)) => Some(candidates::candidate_plan(
                pool, objective, org_id, project_id, planning, capacity,
            ).await?),
            _ => None,
        };
        goals.push(GoalReport {
            domain: objective.domain,
            rust_quality: Some(scarlett_core::goals::RustQualityGoals::for_domain(objective.domain)),
            uncertain: objective.uncertain,
            planning,
            candidate_plan,
            planning_inputs: objective.planning_inputs.clone(),
            id: objective.id.clone(),
            title: objective.title.clone(),
            since: objective.since,
            key_results,
            improvement,
        });
    }
    Ok(GoalsReport { goals })
}

async fn measure_results(
    pool: &PgPool,
    objective: &scarlett_core::goals::Objective,
    org_id: &str,
    project_id: &str,
    until: Option<DateTime<Utc>>,
) -> Result<Vec<KeyResultReport>, GoalReadError> {
    let mut cards = None;
    let mut runs = None;
    let mut reports = Vec::with_capacity(objective.key_results.len());
    for result in &objective.key_results {
        let mut assessment = None;
        let (card_sample, run_sample) = match result.metric {
            Metric::CardsPublishedUnaided => {
                if cards.is_none() {
                    cards = Some(card_publishes(pool, org_id, project_id, objective.since, until).await?);
                }
                (cards, None)
            }
            Metric::RunSuccess => {
                if runs.is_none() {
                    runs = Some(finished_runs(pool, org_id, project_id, objective.since, until).await?);
                }
                (None, runs)
            }
            Metric::HumanJudgment => {
                if until.is_some() {
                    continue;
                }
                assessment = assessment::assessment(pool, org_id, project_id, objective, &result.id).await?;
                (None, None)
            }
        };
        reports.push(KeyResultReport {
            id: result.id.clone(),
            metric: result.metric,
            target_percent: result.target_percent,
            assessment,
            current_percent: card_sample.and_then(CardPublishes::unaided_percent)
                .or_else(|| run_sample.and_then(GoalRuns::success_percent)),
            cards: card_sample,
            runs: run_sample,
            leads_to: result.leads_to.clone(),
        });
    }
    Ok(reports)
}
