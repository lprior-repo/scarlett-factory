use crate::flow::{Board, Card, Phase, PhaseKind, Stay};
use serde::Deserialize;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Row};
use std::str::FromStr;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub boards: Vec<Board>,
    pub cards: Vec<Card>,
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
  AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id = b.id) \
ORDER BY b.id";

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
    let options = PgConnectOptions::from_str(database_url).map_err(|_| StoreError::InvalidUrl)?;
    if let Some((_, after)) = database_url.rsplit_once('@') {
        let host = options.get_host();
        let host = host.strip_prefix('[').unwrap_or(host);
        let after = after.strip_prefix('[').unwrap_or(after);
        let named = after
            .get(..host.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(host));
        if !named {
            return Err(StoreError::InvalidUrl);
        }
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
    Ok(Loaded {
        boards,
        cards,
        malformed,
    })
}
