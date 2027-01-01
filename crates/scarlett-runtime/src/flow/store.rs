use chrono::{DateTime, Utc};
use scarlett_core::flow::{Board, Card, Phase, PhaseKind, Run, RunEnd, RunOutcome, Stay};
use serde::Deserialize;
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use std::time::Duration;

use crate::pg::native_database::connect_options;

pub mod awakeable;
pub mod budget;
pub mod codec;
mod effects;
pub mod expiry;
pub mod group;
pub mod history;
pub mod inbox;
pub mod machines;
pub mod observability;
pub mod projects;
pub mod reconcile;
pub mod recovery;
pub mod retention;
pub mod runs;
pub mod schema;
pub mod shard;
pub mod snapshots;
pub mod steps;
pub mod takeover;
pub mod timers;
pub mod turn;
pub mod types;
pub mod waits;
pub mod workspaces;
pub mod writer;

pub use awakeable::DurablePromiseStore;

#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub boards: Vec<Board>,
    pub cards: Vec<Card>,
    pub runs: Vec<Run>,
    pub malformed: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("database unreachable at {target}")]
    Unavailable { target: String },
    #[error("database query failed: {0}")]
    Query(String),
    #[error("database url is not valid; percent-encode special characters in the password")]
    InvalidUrl,
}

const PHASES_SQL: &str = "SELECT board_key, phase_key, kind FROM factory_board_phases \
WHERE org_id = $1 AND factory_project_id = $2 \
ORDER BY board_key, \"position\"";

const CARDS_SQL: &str = "SELECT b.id::text AS id, COALESCE(b.board, 'work') AS board, b.triage_type, b.stage_history \
FROM factory_board_items b \
WHERE b.org_id = $1 AND b.factory_project_id = $2 \
  AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t \
                  WHERE t.id = b.id AND t.org_id = b.org_id AND t.factory_project_id = b.factory_project_id) \
ORDER BY b.id";

// A run event stores the card id in work_item_id. Runs closed without an end
// event still have the time they were closed, until their row is cleaned up.
const RUNS_SQL: &str = "SELECT COALESCE(s.work_item_id, s.card_id, '') AS card_id, s.at AS started_at, \
  e.at AS ended_at, e.outcome, o.closed_at, o.kickoff_id IS NOT NULL AS tracked \
FROM scarlett.event s \
LEFT JOIN LATERAL ( \
  SELECT e.at, e.outcome \
  FROM scarlett.event e \
  WHERE e.run_id = s.run_id AND e.kind = 'run_end' \
    AND e.org_id = s.org_id AND e.factory_project_id = s.factory_project_id \
    AND (COALESCE(e.work_item_id, e.card_id) IS NULL \
         OR COALESCE(e.work_item_id, e.card_id) = COALESCE(s.work_item_id, s.card_id)) \
    AND e.at >= s.at \
  ORDER BY e.at, e.id \
  LIMIT 1 \
) e ON TRUE \
LEFT JOIN factory_open_runs o ON o.kickoff_id = s.run_id \
WHERE s.kind = 'run_start' AND s.org_id = $1 AND s.factory_project_id = $2 \
ORDER BY s.id";

#[derive(Deserialize)]
struct RawStay {
    stage: String,
    #[serde(rename = "enteredAt")]
    entered_at: String,
    #[serde(rename = "exitedAt", default)]
    exited_at: Option<String>,
}

pub fn work_board() -> Board {
    let phase = |key: &str, kind: PhaseKind| Phase {
        key: key.to_owned(),
        kind,
    };
    Board {
        key: "work".to_owned(),
        phases: vec![
            phase("intake", PhaseKind::Resting),
            phase("triage", PhaseKind::Working),
            phase("planning", PhaseKind::Working),
            phase("execute", PhaseKind::Working),
            phase("pr-review", PhaseKind::Working),
            phase("done", PhaseKind::Terminal),
            phase("canceled", PhaseKind::Terminal),
        ],
    }
}

pub async fn connect(database_url: &str) -> Result<PgPool, StoreError> {
    let options = connect_options(database_url).map_err(|_| StoreError::InvalidUrl)?;
    let after_scheme = database_url
        .split_once("://")
        .map_or(database_url, |(_, rest)| rest);
    let past_authority = after_scheme
        .find(['/', '?', '#'])
        .and_then(|end| after_scheme.get(end..))
        .unwrap_or("");
    if past_authority.contains('@') {
        return Err(StoreError::InvalidUrl);
    }
    let options = options.options([("default_transaction_read_only", "on")]);
    let target = format!(
        "{}:{}/{}",
        options.get_host(),
        options.get_port(),
        options.get_database().unwrap_or("")
    );
    PgPoolOptions::new()
        .max_connections(2)
        .acquire_timeout(Duration::from_secs(5))
        .connect_with(options)
        .await
        .map_err(|_| StoreError::Unavailable { target })
}

fn query_error(e: sqlx::Error) -> StoreError {
    match e.as_database_error() {
        Some(db) => StoreError::Query(db.message().to_owned()),
        None => StoreError::Query(e.to_string()),
    }
}

fn millis(text: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.timestamp_millis())
}

fn parse_history(value: serde_json::Value) -> Option<Vec<Stay>> {
    let raw: Vec<RawStay> = serde_json::from_value(value).ok()?;
    raw.into_iter()
        .map(|s| {
            let exited_ms = match s.exited_at {
                Some(text) => Some(millis(&text)?),
                None => None,
            };
            Some(Stay {
                entered_ms: millis(&s.entered_at)?,
                stage: s.stage,
                exited_ms,
            })
        })
        .collect()
}

fn run_outcome(text: &str) -> RunOutcome {
    match text {
        "complete" => RunOutcome::Complete,
        "error" => RunOutcome::Error,
        "interrupted" => RunOutcome::Interrupted,
        _ => RunOutcome::Unknown,
    }
}

async fn load_runs(pool: &PgPool, org_id: &str, project_id: &str) -> Result<Vec<Run>, sqlx::Error> {
    let rows = sqlx::query(RUNS_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            let started_at: DateTime<Utc> = row.try_get("started_at")?;
            let ended_at: Option<DateTime<Utc>> = row.try_get("ended_at")?;
            let outcome: Option<&str> = row.try_get("outcome")?;
            let closed_at: Option<i64> = row.try_get("closed_at")?;
            let end = match (ended_at, closed_at) {
                (Some(at), _) => RunEnd::At {
                    ended_ms: at.timestamp_millis(),
                    outcome: outcome.map_or(RunOutcome::Unknown, run_outcome),
                },
                (None, Some(closed_ms)) => RunEnd::At {
                    ended_ms: closed_ms,
                    outcome: RunOutcome::Unknown,
                },
                (None, None) if row.try_get("tracked")? => RunEnd::Open,
                (None, None) => RunEnd::Lost,
            };
            Ok(Run {
                card_id: row.try_get("card_id")?,
                started_ms: started_at.timestamp_millis(),
                end,
            })
        })
        .collect()
}

pub async fn load(pool: &PgPool, org_id: &str, project_id: &str) -> Result<Loaded, StoreError> {
    let phase_rows = sqlx::query(PHASES_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(query_error)?;
    let mut boards: Vec<Board> = Vec::new();
    for row in &phase_rows {
        let board_key: String = row.try_get("board_key").map_err(query_error)?;
        let phase_key: String = row.try_get("phase_key").map_err(query_error)?;
        let kind: String = row.try_get("kind").map_err(query_error)?;
        let Some(kind) = PhaseKind::parse(&kind) else {
            continue;
        };
        let phase = Phase {
            key: phase_key,
            kind,
        };
        match boards.last_mut() {
            Some(board) if board.key == board_key => board.phases.push(phase),
            _ => boards.push(Board {
                key: board_key,
                phases: vec![phase],
            }),
        }
    }
    if !boards.iter().any(|b| b.key == "work") {
        boards.push(work_board());
    }

    let card_rows = sqlx::query(CARDS_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(pool)
        .await
        .map_err(query_error)?;
    let mut cards = Vec::new();
    let mut malformed = Vec::new();
    for row in &card_rows {
        let id: String = row.try_get("id").map_err(query_error)?;
        let board: String = row.try_get("board").map_err(query_error)?;
        let kind: Option<String> = row.try_get("triage_type").map_err(query_error)?;
        let history: serde_json::Value = row.try_get("stage_history").map_err(query_error)?;
        match parse_history(history) {
            Some(history) => cards.push(Card {
                id,
                board,
                kind,
                history,
            }),
            None => malformed.push(id),
        }
    }
    let runs = load_runs(pool, org_id, project_id)
        .await
        .map_err(query_error)?;
    Ok(Loaded {
        boards,
        cards,
        runs,
        malformed,
    })
}
