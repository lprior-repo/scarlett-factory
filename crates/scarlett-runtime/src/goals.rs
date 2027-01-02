pub(crate) mod aged;
mod assessment;
mod outcome_samples;
#[cfg(target_os = "linux")]
pub(crate) use outcome_samples::save_comparison;
pub use outcome_samples::{ItemOutcomeSample, OutcomeSample, RecordOutcomeSample, outcome_samples, record_finished_check, record_outcome_sample};
mod bet_verdicts;
pub use bet_verdicts::record_bet_verdict;
pub(crate) mod improvement_decisions;
pub mod factory_experiment;
pub mod laboratory;
mod factory_control_limits;
pub use improvement_decisions::record_improvement_decision;
mod candidates;
pub mod hypothesis_work;
pub mod roadmap;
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
    #[error("outcome comparison is invalid or conflicts with an existing measurement")]
    InvalidOutcomeComparison,
    #[error("monthly goal reporting period is outside the supported date range")]
    InvalidReportingPeriod,
}

/// Audit rows and run events both name a card by its board item id. A publish
/// only counts once the run that published has a matching recorded end before
/// the reporting cutoff. A run with no recorded end counts as a failure.
const CARD_PUBLISHES_SQL: &str = "WITH params AS ( \
  SELECT COALESCE($4::timestamptz, CURRENT_TIMESTAMP) AS cutoff \
), started AS ( \
  SELECT e.work_item_id, min(e.at) AS at, max(e.id) AS last_event FROM scarlett.event e, params \
  WHERE kind = 'run_start' AND work_item_id IS NOT NULL AND org_id = $1 AND factory_project_id = $2 \
    AND at < params.cutoff \
    AND ($5::text IS NULL OR EXISTS (SELECT 1 FROM public.factory_board_items b \
      WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id::text = e.work_item_id \
        AND b.metadata->>'objectiveId' = $5)) \
  GROUP BY work_item_id HAVING min(at) >= $3 \
), published AS ( \
  SELECT s.work_item_id, min(p.at) AS at, max(greatest(p.id,e.id)) AS last_event FROM started s \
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
  SELECT p.at IS NOT NULL AS published, greatest(s.last_event,p.last_event) AS last_event, ( \
    SELECT bit_xor(hashtextextended(a.id::text,0)) FROM audit_events a \
    WHERE a.org_id = $1 AND a.factory_project_id = $2 AND a.actor_type = 'human' \
      AND a.occurred_at > s.at AND a.occurred_at <= p.at \
      AND a.targets @> jsonb_build_array(jsonb_build_object('type', 'work_item', 'id', s.work_item_id)) \
  ) AS help_event \
  FROM started s LEFT JOIN published p USING (work_item_id) \
) \
SELECT count(*), count(*) FILTER (WHERE published), count(*) FILTER (WHERE published AND help_event IS NULL), \
       coalesce(max(last_event),0), coalesce(bit_xor(help_event),0) \
FROM cards";

/// `until` leaves out everything from that moment on; `None` counts up to now.
pub async fn card_publishes(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
) -> Result<CardPublishes, GoalReadError> {
    Ok(objective_card_publishes(pool, org_id, project_id, since, until, None).await?.0)
}

async fn objective_card_publishes(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
    objective_id: Option<&str>,
) -> Result<(CardPublishes, (i64, i64)), GoalReadError> {
    let (started, published, unaided, event, audit): (i64, i64, i64, i64, i64) = sqlx::query_as(CARD_PUBLISHES_SQL)
        .bind(org_id)
        .bind(project_id)
        .bind(since)
        .bind(until)
        .bind(objective_id)
        .fetch_one(pool)
        .await?;
    let count = |value: i64| u64::try_from(value).map_err(|_| GoalReadError::Count);
    Ok((CardPublishes {
        started: count(started)?,
        published: count(published)?,
        unaided: count(unaided)?,
    }, (event, audit)))
}

async fn finished_runs(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
    since: DateTime<Utc>,
    until: Option<DateTime<Utc>>,
    objective_id: Option<&str>,
) -> Result<(GoalRuns, i64), GoalReadError> {
    let (finished, successful, event): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE outcome = 'complete'), coalesce(max(id),0) FROM scarlett.event e \
         WHERE org_id = $1 AND factory_project_id = $2 AND kind = 'run_end' \
           AND at >= $3 AND at < COALESCE($4, CURRENT_TIMESTAMP) \
           AND ($5::text IS NULL OR EXISTS (SELECT 1 FROM public.factory_board_items b \
             WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id::text = e.work_item_id \
               AND b.metadata->>'objectiveId' = $5))",
    )
    .bind(org_id)
    .bind(project_id)
    .bind(since)
    .bind(until)
    .bind(objective_id)
    .fetch_one(pool)
    .await?;
    let count = |value| u64::try_from(value).map_err(|_| GoalReadError::Count);
    Ok((GoalRuns {
        finished: count(finished)?,
        successful: count(successful)?,
    }, event))
}

async fn goal_bytes(path: &Path) -> Result<Vec<u8>, GoalReadError> {
    let file = tokio::fs::File::open(path).await?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(GoalReadError::TooLarge);
    }
    Ok(bytes)
}

pub(crate) async fn load(path: &Path) -> Result<GoalsFile, GoalReadError> {
    Ok(GoalsFile::parse(&goal_bytes(path).await?)?)
}

pub async fn work_plan_revision(path: &Path, project_id: &str, metadata: &serde_json::Value) -> Result<Option<String>, GoalReadError> {
    use sha2::{Digest, Sha256};
    let bytes = goal_bytes(path).await?;
    let goals = GoalsFile::parse(&bytes)?;
    if !work_hypothesis_matches(&goals, project_id, metadata) { return Ok(None); }
    Ok(Some(format!("{:x}", Sha256::digest(&bytes))))
}

pub async fn work_hypothesis_valid(path: &Path, project_id: &str, metadata: &serde_json::Value) -> Result<bool, GoalReadError> {
    Ok(work_plan_revision(path, project_id, metadata).await?.is_some())
}

pub(crate) fn work_hypothesis_matches(goals: &GoalsFile, project_id: &str, metadata: &serde_json::Value) -> bool {
    let Some(objective_id) = metadata.get("objectiveId") else { return false };
    let Some(objective_id) = objective_id.as_str().filter(|value| !value.trim().is_empty()) else { return false };
    let Some(hypothesis) = metadata.get("hypothesis").and_then(serde_json::Value::as_str) else { return false };
    if hypothesis.trim().is_empty() || hypothesis.len() > 1024 { return false; }
    let Some(key_result_id) = metadata.get("keyResultId").and_then(serde_json::Value::as_str) else { return false };
    let Some(delta) = metadata.get("expectedDelta").and_then(serde_json::Value::as_f64) else { return false };
    if !delta.is_finite() || delta == 0.0 { return false; }
    goals.for_project(project_id).any(|goal| goal.id == objective_id && goal.since <= Utc::now()
        && goal.key_results.iter().any(|result| result.id == key_result_id && result.metric != Metric::HumanJudgment))
}

pub async fn variant_allowed(path: &Path, project_id: &str, goal_id: &str) -> Result<bool, GoalReadError> {
    let goals = load(path).await?;
    Ok(goals.for_project(project_id).any(|goal| {
        goal.id == goal_id && scarlett_core::goals::preset::LoopPreset::for_domain(goal.domain)
            .variants_allowed(goal.uncertain)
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

pub async fn sweep_aged(pool: &PgPool, path: &Path, org_id: &str, project_id: &str) -> Result<u64, GoalReadError> {
    let file = load(path).await?;
    let now = Utc::now();
    let mut changed = 0_u64;
    for objective in file.for_project(project_id).filter(|goal| goal.since <= now) {
        let targets = objective.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(objective.domain));
        changed = changed.saturating_add(aged::sweep(pool, org_id, project_id, &objective.id, targets, now).await?);
    }
    Ok(changed)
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
        let key_results: Vec<_> = measure_results(pool, objective, org_id, project_id, until).await?
            .into_iter().map(|(report, _)| report).collect();
        let improvement = objective.improvement.as_ref().map(|metrics| {
            ImprovementReview::from_results(metrics, &key_results)
        });
        let planning = objective.planning_targets.unwrap_or_else(|| PlanningTargets::for_domain(objective.domain));
        let candidate_plan = match (until, objective.planning_capacity) {
            (None, Some(capacity)) => Some(candidates::candidate_plan(
                pool, objective, org_id, project_id, planning, capacity, file.improvement_share_percent,
            ).await?),
            _ => None,
        };
        goals.push(GoalReport {
            domain: objective.domain,
            loop_preset: Some(scarlett_core::goals::preset::LoopPreset::for_domain(objective.domain)),
            rust_quality: Some(scarlett_core::goals::RustQualityGoals::for_domain(objective.domain)),
            uncertain: objective.uncertain,
            planning: Some(planning),
            candidate_plan,
            planning_inputs: objective.planning_inputs.clone(),
            id: objective.id.clone(),
            title: objective.title.clone(),
            owner: objective.owner.clone(),
            budget_status: if let Ok(project) = uuid::Uuid::parse_str(project_id) {
                sqlx::query_scalar("SELECT status FROM factory_goal_budget_states WHERE org_id=$1 AND project_id=$2 AND goal_id=$3")
                    .bind(org_id).bind(project).bind(&objective.id).fetch_optional(pool).await?
            } else { None },
            since: objective.since,
            business_outcome: scarlett_core::goals::BusinessOutcome::from_results(&key_results),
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
) -> Result<Vec<(KeyResultReport, (i64, i64))>, GoalReadError> {
    let mut cards = None;
    let mut runs = None;
    let mut reports = Vec::with_capacity(objective.key_results.len());
    let linked: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND metadata->>'objectiveId'=$3 AND NOT metadata ? 'goalResultKey')")
        .bind(org_id).bind(project_id).bind(&objective.id).fetch_one(pool).await?;
    for result in &objective.key_results {
        let mut assessment = None;
        let (card_sample, run_sample, source) = match result.metric {
            Metric::CardsPublishedUnaided => {
                if cards.is_none() {
                    cards = Some(objective_card_publishes(pool, org_id, project_id, objective.since, until,
                        linked.then_some(objective.id.as_str())).await?);
                }
                (cards.map(|sample| sample.0), None, cards.map_or((0, 0), |sample| sample.1))
            }
            Metric::RunSuccess => {
                if runs.is_none() {
                    runs = Some(finished_runs(pool, org_id, project_id, objective.since, until,
                        linked.then_some(objective.id.as_str())).await?);
                }
                (None, runs.map(|sample| sample.0), (runs.map_or(0, |sample| sample.1), 0))
            }
            Metric::HumanJudgment => {
                let observed = assessment::assessment(pool, org_id, project_id, objective, &result.id, until).await?;
                let id = observed.as_ref().map_or(0, |(_, id)| *id);
                assessment = observed.map(|(value, _)| value);
                (None, None, (id, 0))
            }
        };
        let current_percent = card_sample.and_then(CardPublishes::unaided_percent)
            .or_else(|| run_sample.and_then(GoalRuns::success_percent));
        let missed = match (current_percent, result.target_percent) {
            (Some(current), Some(target)) => match result.direction {
                Some(scarlett_core::goals::GoalDirection::Decrease) => current > target,
                _ => current < target,
            },
            _ => assessment.as_ref().is_some_and(|value| value.judgment == scarlett_core::goals::Judgment::NeedsWork),
        };
        let progress_percent = match (result.baseline, result.target_percent, current_percent) {
            (Some(baseline), Some(target), Some(current)) if target != baseline => {
                let distance = match result.direction {
                    Some(scarlett_core::goals::GoalDirection::Decrease) => (baseline - current, baseline - target),
                    _ => (current - baseline, target - baseline),
                };
                (distance.1 > 0.0).then_some(100.0 * distance.0 / distance.1)
            }
            _ => None,
        };
        reports.push((KeyResultReport {
            id: result.id.clone(),
            metric: result.metric,
            project_wide: result.metric != Metric::HumanJudgment && !linked,
            outcome_group: result.outcome_group,
            target_percent: result.target_percent,
            assessment,
            current_percent,
            baseline: result.baseline,
            direction: result.direction,
            progress_percent,
            executable_spec: result.executable_spec.clone(),
            controller_action: missed.then_some(scarlett_core::controller_action::ControllerAction::ReconsiderOutcome),
            cards: card_sample,
            runs: run_sample,
            leads_to: result.leads_to.clone(),
        }, source));
    }
    Ok(reports)
}
