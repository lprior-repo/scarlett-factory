use std::path::Path;

use chrono::{DateTime, Utc};
use scarlett_core::goals::{
    CardPublishes, GoalReport, GoalsError, GoalsFile, GoalsReport, KeyResultReport,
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
        let cards = card_publishes(pool, org_id, project_id, objective.since, until).await?;
        let mut key_results = Vec::with_capacity(objective.key_results.len());
        for result in &objective.key_results {
            key_results.push(KeyResultReport {
                id: result.id.clone(),
                metric: result.metric,
                target_percent: result.target_percent,
                current_percent: cards.unaided_percent(),
                cards,
            });
        }
        goals.push(GoalReport {
            id: objective.id.clone(),
            title: objective.title.clone(),
            since: objective.since,
            key_results,
        });
    }
    Ok(GoalsReport { goals })
}
