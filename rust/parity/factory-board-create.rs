//! Local POST of an ordinary stored board. Delegate unsupported inputs before taking the write.

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::rejection::PathRejection;
use axum::extract::{Path, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use serde_json::{Value, json};

use crate::original::{self, Original};

use super::factory_audit_write::{self, Event};
use super::factory_board_reads::{self, BoardRead, split_requires_original, stored_skill_problems};
use super::factory_board_shape_issues::{self, Shape};
use super::factory_boards::{
    BoardDefinition, WORK_BOARD_KEY, current_exit_tool, current_rule_group,
};
use super::factory_feed_events::bump_board_version;
use super::factory_intake_board_compile::valid_create_input;
use super::factory_intake_registry::{
    RegistryError, create_custom_board, insert_custom_board, lock_board_definition,
    registry_snapshot, replace_locked_board,
};
use super::factory_projects::is_uuid;
use super::factory_sandbox_env_read::project_exists;
use super::{ProjectReads, local_mutation_request, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;

pub(super) async fn handle(
    State(original): State<Original>,
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return original::proxy(State(original), request).await;
    };
    if !storage.native_features
        || !matches!(original, Original::Disabled)
        || !local_mutation_request(&request)
    {
        return original::proxy(State(original), request).await;
    }
    let pool = &storage.pool;
    let missing = |headers| {
        native_json(
            StatusCode::NOT_FOUND,
            json!({"error": "Project not found"}),
            headers,
        )
    };
    if !is_uuid(&project) {
        return missing(request.headers());
    }
    match project_exists(pool, LOCAL, &project).await {
        Ok(true) => {}
        Ok(false) => return missing(request.headers()),
        Err(error) => return internal(error, request.headers()),
    }
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
        return native_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
            headers,
        );
    };
    let text = String::from_utf8_lossy(&bytes);
    let input: Value = match serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)) {
        Ok(input) => input,
        // BoardRoutes.#body catches every JSON parse error and returns this refusal (boards.js:47-55).
        Err(_) => {
            return refusal(
                StatusCode::BAD_REQUEST,
                "invalid_request",
                "Invalid JSON body.",
                headers,
            );
        }
    };
    if input["key"] == WORK_BOARD_KEY {
        return refusal(
            StatusCode::CONFLICT,
            "code_board",
            "Board \"work\" is defined in code and can't be created over here.",
            headers,
        );
    }
    let fallback = |parts, bytes| {
        original::proxy(
            State(original),
            Request::from_parts(parts, Body::from(bytes)),
        )
    };
    match factory_board_shape_issues::check(&input) {
        Shape::Clean => {}
        Shape::Refused(message) => {
            return refusal(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_board",
                message,
                headers,
            );
        }
        Shape::Unported => return fallback(parts, bytes).await,
    }
    if !valid_create_input(&input) {
        return fallback(parts, bytes).await;
    }
    let Ok(mut board) = serde_json::from_value::<BoardDefinition>(input) else {
        return fallback(parts, bytes).await;
    };
    for phase in &mut board.phases {
        let Ok(auto_start_when) = current_rule_group(std::mem::take(&mut phase.auto_start_when))
        else {
            return fallback(parts, bytes).await;
        };
        let Ok(exit_tool) = current_exit_tool(std::mem::take(&mut phase.exit_tool)) else {
            return fallback(parts, bytes).await;
        };
        phase.auto_start_when = auto_start_when;
        phase.exit_tool = exit_tool;
    }
    let problems = match stored_skill_problems(pool, LOCAL, &project, &board).await {
        Ok(problems) => problems,
        Err(error) => return internal(error, headers),
    };
    let unknown: Vec<_> = problems
        .into_iter()
        .filter(|problem| problem.contains("but no such skill exists"))
        .collect();
    if !unknown.is_empty() {
        return refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "unknown_skill",
            unknown.join(" "),
            headers,
        );
    }
    match split_requires_original(pool, LOCAL, &project).await {
        Ok(false) => {}
        Ok(true) => return fallback(parts, bytes).await,
        Err(error) => return internal(error, headers),
    }
    let snapshot = match registry_snapshot(pool, LOCAL, &project).await {
        Ok(snapshot) if snapshot.prepared => snapshot,
        Ok(_) => return fallback(parts, bytes).await,
        Err(error) => return internal(error, headers),
    };
    let created = if board.key == "review" {
        // takeReviewKey (board-writes.js:240-242) runs unless a board of the project's own holds
        // the key; the factory's untouched seed under it is replaced in place, the vendor's
        // `over` predicate (board-writes.js:113).
        if snapshot
            .stored
            .iter()
            .any(|stored| stored.key == "review" && !stored.untouched_review())
        {
            return fallback(parts, bytes).await;
        }
        match take_review_key(pool, LOCAL, &project, LOCAL, &board).await {
            Ok(ReviewTake::Written) => true,
            Ok(ReviewTake::Exists) => false,
            Ok(ReviewTake::InUse(cards)) => {
                return native_json(StatusCode::CONFLICT, review_in_use_body(cards), headers);
            }
            Err(error) => return internal(error, headers),
        }
    } else {
        // After this point, a storage failure may have occurred after the COMMIT reached Postgres.
        match create_custom_board(pool, LOCAL, &project, LOCAL, &board).await {
            Ok(created) => created,
            Err(error) => return internal(error, headers),
        }
    };
    if !created {
        return refusal(
            StatusCode::CONFLICT,
            "board_exists",
            format!("Board \"{}\" already exists in this project.", board.key),
            headers,
        );
    }
    let event = Event {
        org: LOCAL,
        actor: LOCAL,
        project: project.as_str(),
        action: "factory.board.created",
        targets: json!([{"type":"board","id":board.key,"name":board.name}]),
        metadata: json!({}),
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        eprintln!("Native board create audit failed: {error}");
    }
    match factory_board_reads::get(pool, LOCAL, &project, Some(&board.key)).await {
        Ok(BoardRead::Native(body)) => native_json(StatusCode::CREATED, body, headers),
        Ok(BoardRead::BoardNotFound(body)) => native_json(StatusCode::NOT_FOUND, body, headers),
        Ok(board) => internal(
            format_args!("unexpected post-create detail: {board:?}"),
            headers,
        ),
        Err(error) => internal(error, headers),
    }
}

fn refusal(
    status: StatusCode,
    code: &str,
    message: impl AsRef<str>,
    headers: &HeaderMap,
) -> Response {
    native_json(
        status,
        json!({"error":code,"message":message.as_ref()}),
        headers,
    )
}

fn internal(error: impl std::fmt::Display, headers: &HeaderMap) -> Response {
    eprintln!("Native board create failed: {error}");
    native_json(
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"error":"Internal server error"}),
        headers,
    )
}

const OPEN_REVIEW_CARDS_SQL: &str = "WITH review_rows AS (SELECT b.id, b.stages FROM factory_board_items b \
     WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.board = 'review' FOR UPDATE) \
     SELECT count(*) FILTER (WHERE EXISTS (SELECT 1 FROM jsonb_array_elements_text(to_jsonb(b.stages)) AS s(stage) \
                 WHERE s.stage NOT IN ('done', 'canceled') OR s.stage IS NULL)), \
     COALESCE(array_agg(b.id::text), ARRAY[]::text[]) FROM review_rows b";

/// The Review rows one transaction locked, and how many of them still hold open cards.
pub(super) struct LockedReviewRows {
    pub(super) open: i64,
    pub(super) ids: Vec<String>,
}

/// The project-wide lock every writer that can place a card on the Review board takes before
/// touching it, and the Review takeover takes before counting. A placement that commits first is
/// counted; one that starts after the takeover sees the released board.
pub(super) async fn lock_review_placements(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT pg_advisory_xact_lock(hashtextextended(\
         jsonb_build_array($1::text, $2::text, 'review-placement')::text, 0))",
    )
    .bind(org)
    .bind(project)
    .execute(connection)
    .await?;
    Ok(())
}

/// Open cards left on the retired Review board: the vendor counts placements whose stage is
/// not Done or Canceled, a null stage included (legacy-review.js:21-23, :83). The lock comes first
/// so no placement onto Review is in flight; the statement then locks every Review row it sees
/// and returns their ids, so the release that follows acts only on the rows checked.
pub(super) async fn open_review_cards(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
) -> Result<LockedReviewRows, sqlx::Error> {
    lock_review_placements(connection, org, project).await?;
    let (open, ids): (i64, Vec<String>) = sqlx::query_as(OPEN_REVIEW_CARDS_SQL)
        .bind(org)
        .bind(project)
        .fetch_one(connection)
        .await?;
    Ok(LockedReviewRows { open, ids })
}

/// Stores the Work placement of every card on the retired Review board, the way
/// releaseLegacyReviewCards does (legacy-review.js:63-90, after its open check): `board` becomes
/// `work`, and `review` stages and history entries read as `pr-review`. Returns the rows rewritten.
const RELEASE_REVIEW_ROWS_SQL: &str = "UPDATE factory_board_items SET board = 'work', \
     stages = COALESCE((SELECT jsonb_agg(CASE WHEN s.stage = to_jsonb('review'::text) \
         THEN to_jsonb('pr-review'::text) ELSE s.stage END ORDER BY s.ord) \
       FROM jsonb_array_elements(stages) WITH ORDINALITY AS s(stage, ord)), '[]'::jsonb), \
     stage_history = COALESCE((SELECT jsonb_agg(CASE WHEN h.entry->>'stage' = 'review' \
         THEN jsonb_set(h.entry, '{stage}', to_jsonb('pr-review'::text)) ELSE h.entry END \
         ORDER BY h.ord) \
       FROM jsonb_array_elements(stage_history) WITH ORDINALITY AS h(entry, ord)), '[]'::jsonb) \
     WHERE org_id = $1 AND factory_project_id = $2 AND board = 'review' AND id::text = ANY($3)";

pub(super) async fn release_review_rows(
    connection: &mut sqlx::PgConnection,
    org: &str,
    project: &str,
    locked: &[String],
) -> Result<u64, sqlx::Error> {
    let released = sqlx::query(RELEASE_REVIEW_ROWS_SQL)
        .bind(org)
        .bind(project)
        .bind(locked)
        .execute(connection)
        .await?;
    Ok(released.rows_affected())
}

enum ReviewTake {
    /// The board was inserted, or replaced the factory's untouched seed under the key.
    Written,
    /// A board of the project's own is stored under the key: board_exists.
    Exists,
    /// The retired Review board still holds this many open cards.
    InUse(i64),
}

/// The vendor's `create` with takeReviewKey as its `before` (board-writes.js:113, :240-242): one
/// transaction that refuses a project's own board under the key, refuses while the retired Review
/// board holds open cards, releases its placements, then writes the board.
async fn take_review_key(
    pool: &sqlx::PgPool,
    org: &str,
    project: &str,
    actor: &str,
    board: &BoardDefinition,
) -> Result<ReviewTake, RegistryError> {
    let mut tx = pool.begin().await?;
    let outcome = match lock_board_definition(&mut tx, org, project, &board.key).await? {
        Some(stored) if !stored.untouched_review() => return Ok(ReviewTake::Exists),
        stored => stored,
    };
    let locked = open_review_cards(&mut tx, org, project).await?;
    if locked.open > 0 {
        return Ok(ReviewTake::InUse(locked.open));
    }
    if release_review_rows(&mut tx, org, project, &locked.ids).await? > 0 {
        bump_board_version(&mut *tx, org, project).await?;
    }
    let written = match outcome {
        None => insert_custom_board(&mut tx, org, project, actor, board).await?,
        Some(_) => {
            replace_locked_board(&mut tx, org, project, actor, board).await?;
            true
        }
    };
    tx.commit().await?;
    Ok(if written {
        ReviewTake::Written
    } else {
        ReviewTake::Exists
    })
}

pub(super) fn review_in_use_body(cards: i64) -> Value {
    let (count, verb) = if cards == 1 {
        ("card", "it")
    } else {
        ("cards", "them")
    };
    let message = format!(
        "The retired Review board still has {cards} open {count}; move or finish {verb} before a board takes the key \"review\"."
    );
    json!({"error":"board_in_use","message":message,"cards":cards})
}

#[cfg(test)]
mod tests {
    use super::lock_review_placements;
    use sqlx::Connection;
    use std::time::Duration;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn review_takeover_waits_for_an_in_flight_placement_until_it_commits() {
        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        assert_eq!(
            std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref(),
            Ok("yes")
        );
        let (org, project) = ("lock-org", "lock-project");
        let mut placement = sqlx::PgConnection::connect(&url).await.unwrap();
        let mut takeover = sqlx::PgConnection::connect(&url).await.unwrap();
        let mut in_flight = placement.begin().await.unwrap();
        lock_review_placements(&mut in_flight, org, project)
            .await
            .unwrap();
        let waiter = tokio::spawn(async move {
            let mut tx = takeover.begin().await.unwrap();
            lock_review_placements(&mut tx, org, project).await.unwrap();
            tx.commit().await.unwrap();
        });
        let mut waiter = waiter;
        assert!(
            tokio::time::timeout(Duration::from_millis(500), &mut waiter)
                .await
                .is_err(),
            "takeover ran while a placement still held the Review lock"
        );
        in_flight.commit().await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), waiter)
            .await
            .expect("takeover should proceed once the placement commits")
            .unwrap();
    }
}
