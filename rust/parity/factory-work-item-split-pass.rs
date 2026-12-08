//! Native whole-table legacy work-item split backfill (split-migration.js backfillLegacyCards,
//! recordWorkItemSplitComplete) and its marker table (work-item-schema.js:342-358).
//!
//! The original copies in `(org, project, created_at, id)` order on a full pass, and once a
//! finished pass recorded a watermark, only rows after it in `(updated_at, id)` order
//! (base.js:926-973). Each project's board version is bumped once per written page, and the newest
//! legacy row read before the pass began is recorded at millisecond precision, like the original.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::watch;

use super::factory_board_reads::split_requires_original;
use super::factory_feed_events::bump_board_version;
use super::factory_intake_registry::registry;
use super::factory_metrics_storage::{
    SplitBootState, SplitWindow, Watermark, latest_legacy_watermark, read_split_boot_state,
};
use super::factory_work_item_split_migration::migrate_legacy_row;
use super::factory_work_item_terminal::{Boards, open_pass_terminal};

const PAGE_SIZE: i64 = 200;

const STATE_DDL: &str = "CREATE TABLE IF NOT EXISTS factory_work_item_split_state (\
    id text PRIMARY KEY, \
    legacy_updated_at timestamptz, \
    legacy_id text, \
    completed_at timestamptz NOT NULL)";
/// The legacy rows a pass reads and where its next page starts (base.js:926-973). With no
/// watermark a pass walks every row in `(org, project, created_at, id)` order; with one it walks
/// only rows strictly after it in `(updated_at, id)` order, so rows a finished pass read are never
/// revisited.
enum Walk {
    Full(Option<FullKey>),
    Since(UpdatedKey),
}

struct FullKey {
    org: String,
    project: String,
    created_at: String,
    id: String,
}

struct UpdatedKey {
    updated_at: String,
    id: String,
}

fn page_key(row: &Value, key: &str) -> Result<String, sqlx::Error> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| sqlx::Error::Protocol("legacy work item row without its page keys".into()))
}

impl Walk {
    fn of(watermark: Option<Watermark>) -> Self {
        match watermark {
            None => Self::Full(None),
            Some(watermark) => Self::Since(UpdatedKey {
                updated_at: watermark.updated_at,
                id: watermark.id,
            }),
        }
    }

    /// Reads the page after the current position, or the first page of a full walk.
    async fn page(&self, pool: &PgPool, size: i64) -> Result<Vec<Value>, sqlx::Error> {
        match self {
            Self::Full(None) => {
                sqlx::query_scalar(FIRST_PAGE_SQL)
                    .bind(size)
                    .fetch_all(pool)
                    .await
            }
            Self::Full(Some(key)) => {
                sqlx::query_scalar(NEXT_PAGE_SQL)
                    .bind(&key.org)
                    .bind(&key.project)
                    .bind(&key.created_at)
                    .bind(&key.id)
                    .bind(size)
                    .fetch_all(pool)
                    .await
            }
            Self::Since(key) => {
                sqlx::query_scalar(UPDATED_PAGE_SQL)
                    .bind(&key.updated_at)
                    .bind(&key.id)
                    .bind(size)
                    .fetch_all(pool)
                    .await
            }
        }
    }

    /// Moves the position to the last row of a page.
    fn advance(&mut self, row: &Value) -> Result<(), sqlx::Error> {
        match self {
            Self::Full(key) => {
                *key = Some(FullKey {
                    org: page_key(row, "org_id")?,
                    project: page_key(row, "factory_project_id")?,
                    created_at: page_key(row, "created_at")?,
                    id: page_key(row, "id")?,
                });
            }
            Self::Since(key) => {
                *key = UpdatedKey {
                    updated_at: page_key(row, "updated_at")?,
                    id: page_key(row, "id")?,
                };
            }
        }
        Ok(())
    }
}

const FIRST_PAGE_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    ORDER BY w.org_id, w.factory_project_id, w.created_at, w.id::text LIMIT $1";
const NEXT_PAGE_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    WHERE (w.org_id, w.factory_project_id, w.created_at, w.id::text) \
    > ($1::text, $2::text, $3::timestamptz, $4::text) \
    ORDER BY w.org_id, w.factory_project_id, w.created_at, w.id::text LIMIT $5";
const UPDATED_PAGE_SQL: &str = "SELECT to_jsonb(w) FROM work_items w \
    WHERE (w.updated_at, w.id::text) > ($1::timestamptz, $2::text) \
    ORDER BY w.updated_at, w.id::text LIMIT $3";
const RECORD_SQL: &str = "INSERT INTO factory_work_item_split_state \
    (id, legacy_updated_at, legacy_id, completed_at) \
    VALUES ('work_item_split', date_trunc('milliseconds', $1::timestamptz), $2, now()) \
    ON CONFLICT (id) DO UPDATE SET legacy_updated_at = excluded.legacy_updated_at, \
    legacy_id = excluded.legacy_id, completed_at = excluded.completed_at \
    RETURNING legacy_updated_at::text";

/// Decides the split window once at boot from the original's init rule (base.js:905-955).
pub(crate) async fn begin_split_window(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<(), sqlx::Error> {
    let mut connection = pool.acquire().await?;
    window.set(read_split_boot_state(&mut connection, split_requires_original()).await?);
    Ok(())
}

/// Copies every legacy card still pending, then records the watermark read before the pass.
/// A no-op once the marker names the newest legacy row.
pub(crate) async fn backfill_legacy_cards(
    pool: &PgPool,
    window: &SplitWindow,
    stop: &watch::Receiver<bool>,
) -> Result<Option<usize>, sqlx::Error> {
    sqlx::query(STATE_DDL).execute(pool).await?;
    if !window.pending() {
        return Ok(Some(0));
    }
    let mut connection = pool.acquire().await?;
    let newest = latest_legacy_watermark(&mut connection).await?;
    drop(connection);
    let Some(watermark) = newest else {
        window.set(SplitBootState::default());
        return Ok(Some(0));
    };
    let mut copied = 0;
    let mut walk = Walk::of(window.since());
    loop {
        if stop_requested(stop) {
            return Ok(None);
        }
        let page = walk.page(pool, PAGE_SIZE).await?;
        let Some(last) = page.last() else {
            break;
        };
        walk.advance(last)?;
        let full_page = page.len() as i64 == PAGE_SIZE;
        let mut written = BTreeSet::new();
        let mut stopped = false;
        for row in &page {
            // The stop is seen before each card, so a write already in flight finishes first.
            if stop_requested(stop) {
                stopped = true;
                break;
            }
            let (Some(org), Some(project)) = (
                row.get("org_id").and_then(Value::as_str),
                row.get("factory_project_id").and_then(Value::as_str),
            ) else {
                continue;
            };
            if migrate_legacy_row(pool, window, row).await? {
                copied += 1;
                written.insert((org.to_owned(), project.to_owned()));
            }
        }
        for (org, project) in &written {
            bump_board_version(pool, org, project).await?;
        }
        if stopped {
            return Ok(None);
        }
        if !full_page {
            break;
        }
    }
    // The original reads its signal once more after the walk (split-migration.js `report.aborted`),
    // so a stop that lands during the last card's write still leaves the marker unrecorded.
    if stop_requested(stop) {
        return Ok(None);
    }
    let updated_at: String = sqlx::query_scalar(RECORD_SQL)
        .bind(&watermark.updated_at)
        .bind(&watermark.id)
        .fetch_one(pool)
        .await?;
    window.set(SplitBootState {
        pending: false,
        since: Some(Watermark {
            id: watermark.id,
            updated_at,
            epoch_ms: watermark.epoch_ms,
        }),
    });
    Ok(Some(copied))
}

fn stop_requested(stop: &watch::Receiver<bool>) -> bool {
    *stop.borrow()
}

/// split-backfill.js `backfillUntilDone`: runs the full backfill until a pass completes, waiting
/// after each failure (5s, doubling, capped at 300s). Runs after the server listens, like factory.js:760-764.
/// Returns once `stop` is set: a pass stops before its next card, and a stopped pass records nothing,
/// like the original's abort signal.
pub(crate) async fn run_split_backfill(
    pool: &PgPool,
    window: &SplitWindow,
    mut stop: watch::Receiver<bool>,
) {
    let mut delay = std::time::Duration::from_secs(5);
    loop {
        match backfill_legacy_cards(pool, window, &stop).await {
            Ok(Some(copied)) => {
                eprintln!("work item split backfill copied {copied} legacy card(s)");
                return;
            }
            Ok(None) => return,
            Err(error) => {
                if stop_requested(&stop) {
                    return;
                }
                eprintln!(
                    "[factory] work item split backfill failed: {error}; retrying in {}s",
                    delay.as_secs()
                );
                tokio::select! {
                    biased;
                    _ = stop.wait_for(|stopped| *stopped) => return,
                    () = tokio::time::sleep(delay) => {}
                }
                delay = (delay * 2).min(std::time::Duration::from_secs(300));
            }
        }
    }
}

const OPEN_PAGE_SIZE: i64 = 500;
const PROJECT_EXISTS_SQL: &str = "SELECT EXISTS (SELECT 1 FROM factory_projects \
    WHERE org_id = $1 AND id::text = $2)";

/// factory.js:656-675 `migrateOpenLegacyCards`, run before the server listens: copies every
/// legacy card its project board does not mark terminal (base.js:952-963). Terminal cards wait
/// for the full backfill. Writes no marker, so the full backfill still runs after it.
pub(crate) async fn migrate_open_legacy_cards(
    pool: &PgPool,
    window: &SplitWindow,
) -> Result<usize, sqlx::Error> {
    sqlx::query(STATE_DDL).execute(pool).await?;
    if !window.pending() {
        return Ok(0);
    }
    let mut projects: BTreeMap<(String, String), Option<Boards>> = BTreeMap::new();
    let mut copied = 0;
    let mut walk = Walk::of(window.since());
    loop {
        let page = walk.page(pool, OPEN_PAGE_SIZE).await?;
        let Some(last) = page.last() else {
            break;
        };
        walk.advance(last)?;
        let full_page = page.len() as i64 == OPEN_PAGE_SIZE;
        let mut written = BTreeSet::new();
        for row in &page {
            let (Some(org), Some(project)) = (
                row.get("org_id").and_then(Value::as_str),
                row.get("factory_project_id").and_then(Value::as_str),
            ) else {
                continue;
            };
            let key = (org.to_owned(), project.to_owned());
            if !projects.contains_key(&key) {
                let boards = load_project_boards(pool, org, project).await?;
                projects.insert(key.clone(), boards);
            }
            let board = row.get("board").and_then(Value::as_str);
            let stages: Vec<String> = row
                .get("stages")
                .and_then(|stages| serde_json::from_value(stages.clone()).ok())
                .unwrap_or_default();
            let terminal =
                open_pass_terminal(projects.get(&key).and_then(Option::as_ref), board, &stages);
            if terminal {
                continue;
            }
            if migrate_legacy_row(pool, window, row).await? {
                copied += 1;
                written.insert(key);
            }
        }
        for (org, project) in &written {
            bump_board_version(pool, org, project).await?;
        }
        if !full_page {
            break;
        }
    }
    Ok(copied)
}

/// factory.js:656-662: a project the store does not list has no boards, and so does one whose
/// registry fails to load, which the original's `isTerminal` catches and treats as not terminal.
async fn load_project_boards(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<Option<Boards>, sqlx::Error> {
    let listed: bool = sqlx::query_scalar(PROJECT_EXISTS_SQL)
        .bind(org)
        .bind(project)
        .fetch_one(pool)
        .await?;
    if !listed {
        return Ok(None);
    }
    Ok(registry(pool, org, project).await.ok().map(|boards| {
        boards
            .into_iter()
            .map(|board| (board.arrival.id, board.arrival.phase_kinds))
            .collect()
    }))
}

#[cfg(test)]
mod tests {
    use std::error::Error;
    use std::str::FromStr;
    use std::time::Duration;

    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use sqlx::{Connection, PgConnection};

    use super::super::factory_metrics_storage::SplitWindow;
    use super::super::factory_work_item_split_migration::plan_card;
    use super::{backfill_legacy_cards, begin_split_window, watch};

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct OracleMarker {
        id: String,
        legacy_id: Option<String>,
        legacy_updated_at: Option<String>,
    }

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct OracleState {
        #[serde(rename = "boardItemIds")]
        board_item_ids: Vec<String>,
        #[serde(rename = "workItemCount")]
        work_item_count: i64,
        #[serde(rename = "markerRows")]
        marker_rows: Vec<OracleMarker>,
    }

    #[derive(serde::Deserialize)]
    struct OracleRun {
        aborted: OracleState,
        resumed: OracleState,
    }

    #[derive(serde::Deserialize)]
    struct OraclePriorMarker {
        prior: OracleState,
        aborted: OracleState,
        resumed: OracleState,
    }

    #[derive(serde::Deserialize)]
    struct OracleFixture {
        fresh: OracleRun,
        #[serde(rename = "priorMarker")]
        prior_marker: OraclePriorMarker,
        #[serde(rename = "priorMarkerFinalRow")]
        prior_marker_final_row: OraclePriorMarker,
    }

    /// Snapshots recorded by node 24 driving the shipped `WorkItemsStorage`
    /// (rust/parity/split-abort-oracle.mjs), the same states this test reaches natively.
    fn oracle_fixture() -> Result<OracleFixture, Box<dyn Error>> {
        Ok(serde_json::from_str(include_str!(
            "split-abort-oracle.json"
        ))?)
    }

    /// The state the oracle snapshots, read with the same queries and text forms.
    async fn split_state(pool: &sqlx::PgPool) -> Result<OracleState, sqlx::Error> {
        let board_item_ids: Vec<String> =
            sqlx::query_scalar("SELECT id::text FROM factory_board_items ORDER BY id")
                .fetch_all(pool)
                .await?;
        let work_item_count: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_work_items")
            .fetch_one(pool)
            .await?;
        let marker_rows = sqlx::query_as::<_, (String, Option<String>, Option<String>)>(
            "SELECT id, legacy_id, to_char(legacy_updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"') FROM factory_work_item_split_state ORDER BY id",
        )
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(id, legacy_id, legacy_updated_at)| OracleMarker {
            id,
            legacy_id,
            legacy_updated_at,
        })
        .collect();
        Ok(OracleState {
            board_item_ids,
            work_item_count,
            marker_rows,
        })
    }

    #[test]
    fn already_split_card_is_not_copied_again() {
        assert_eq!(plan_card(true, Some(1), false), None);
    }

    #[test]
    fn source_owned_by_another_card_is_skipped() {
        assert_eq!(plan_card(false, Some(1), true), None);
    }

    #[test]
    fn malformed_legacy_row_is_skipped() {
        assert_eq!(plan_card::<u8>(false, None, false), None);
    }

    #[test]
    fn pending_card_is_planned_for_insert() {
        assert_eq!(plan_card(false, Some(7), false), Some(7));
    }

    const LEGACY_TABLE_DDL: &str = "CREATE TABLE work_items (\
        id uuid PRIMARY KEY, org_id text NOT NULL, factory_project_id text NOT NULL, board text, \
        external_source json, source_key text, claim_key text, parent_work_item_id text, \
        title text NOT NULL, description text, stages json NOT NULL, stage_history json NOT NULL, \
        sessions json NOT NULL, metadata json, triage_type text, autonomy_armed_at timestamptz, \
        plans_preapproved_at timestamptz, accepted_at timestamptz, comment_count integer DEFAULT 0, \
        feed_activity_at timestamptz, revision integer DEFAULT 1, created_by text NOT NULL, \
        created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)";

    /// One legacy card row. `card` numbers the id suffix (`card` 1 is ...201), `day` is the
    /// January day of both timestamps, so the watermark order follows the card number.
    fn legacy_row(card: u8, title: &str, day: u8) -> String {
        format!(
            "INSERT INTO work_items (id, org_id, factory_project_id, board, title, stages, \
             stage_history, sessions, metadata, revision, created_by, created_at, updated_at) \
             VALUES ('d6000000-0000-4000-8000-0000000002{card:02}', 'local', \
             'a1000000-0000-4000-8000-000000000001', 'work', '{title}', '[\"planning\"]', '[]', \
             '{{}}', '{{}}', 1, 'local', '2026-01-{day:02}T00:00:00Z', '2026-01-{day:02}T00:00:00Z')"
        )
    }

    /// A fresh disposable database named for `label`, holding the legacy table and `seed` rows.
    /// None when the lab is not opted in.
    async fn disposable_db(
        label: &str,
        seed: &[String],
    ) -> Result<Option<(sqlx::PgPool, PgConnectOptions)>, Box<dyn Error>> {
        let Ok(database_url) = std::env::var("DATABASE_URL") else {
            eprintln!(
                "ignored: DATABASE_URL is absent; set it to a fresh disposable PostgreSQL database"
            );
            return Ok(None);
        };
        if std::env::var("SCARLETT_PARITY_DISPOSABLE_DB").as_deref() != Ok("yes") {
            eprintln!(
                "ignored: set SCARLETT_PARITY_DISPOSABLE_DB=yes to opt in to the disposable database test"
            );
            return Ok(None);
        }
        let mut admin = PgConnection::connect(&database_url).await?;
        let name = format!("scarlett_split_{label}_{}", std::process::id());
        sqlx::query(&format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)"))
            .execute(&mut admin)
            .await?;
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&mut admin)
            .await?;
        let options = PgConnectOptions::from_str(&database_url)?.database(&name);
        {
            let mut schema = PgConnection::connect_with(&options).await?;
            crate::fresh_schema::ensure_public_schema(&mut schema)
                .await
                .map_err(|error| format!("schema: {error:?}"))?;
        }
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect_with(options.clone())
            .await?;
        sqlx::query(LEGACY_TABLE_DDL).execute(&pool).await?;
        for row in seed {
            sqlx::query(row).execute(&pool).await?;
        }
        Ok(Some((pool, options)))
    }

    /// Boots `pool` the way the server does (`begin_split_window`), then runs the pass with a stop
    /// that lands while the first card's board insert waits on a lock. That write must finish, the
    /// rest must be skipped, and the marker must stay absent with the split pending, as the
    /// original's abort does (split-migration.js `report.aborted`). The stop is set only once the
    /// block is visible. The resumed pass must copy `resumed_copies` cards and record the marker.
    async fn stop_mid_pass_then_resume(
        pool: &sqlx::PgPool,
        options: &PgConnectOptions,
        aborted: &OracleState,
        resumed: &OracleState,
        resumed_copies: usize,
    ) -> Result<(), Box<dyn Error>> {
        let window = SplitWindow::default();
        begin_split_window(pool, &window).await?;
        assert!(
            window.pending(),
            "a boot over unfinished legacy rows starts the split pending"
        );

        let mut holder = PgConnection::connect_with(options).await?;
        sqlx::query("BEGIN").execute(&mut holder).await?;
        sqlx::query("LOCK TABLE factory_board_items IN SHARE MODE")
            .execute(&mut holder)
            .await?;
        let (stop, stop_rx) = watch::channel(false);
        let backfill = {
            let (pool, window) = (pool.clone(), window.clone());
            tokio::spawn(async move { backfill_legacy_cards(&pool, &window, &stop_rx).await })
        };
        tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE datname = current_database() \
                     AND wait_event_type = 'Lock' AND query ILIKE 'INSERT INTO factory_board_items%')",
                )
                .fetch_one(pool)
                .await?;
                if blocked {
                    return Ok::<(), sqlx::Error>(());
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .map_err(|_| "the first card's board insert never blocked")??;

        stop.send_replace(true);
        sqlx::query("ROLLBACK").execute(&mut holder).await?;
        drop(holder);
        let outcome = backfill.await??;
        assert_eq!(outcome, None, "a stopped pass reports no completed copy");

        assert!(
            window.pending(),
            "an aborted pass must leave the split pending"
        );
        assert_eq!(
            split_state(pool).await?,
            *aborted,
            "the in-flight card finishes, the next is not written, and no marker is recorded"
        );

        let (_resume_stop, resume_rx) = watch::channel(false);
        let copied = backfill_legacy_cards(pool, &window, &resume_rx).await?;
        assert_eq!(
            copied,
            Some(resumed_copies),
            "the resumed pass copies only the cards left behind"
        );
        assert!(!window.pending());
        assert_eq!(
            split_state(pool).await?,
            *resumed,
            "the resumed pass records the marker at the newest legacy row"
        );
        Ok(())
    }

    /// Fresh database: both cards are pending on the first boot and no marker exists.
    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn stop_mid_pass_leaves_marker_absent_and_resumed_pass_completes()
    -> Result<(), Box<dyn Error>> {
        let seed = [
            legacy_row(1, "First legacy card", 10),
            legacy_row(2, "Second legacy card", 11),
        ];
        let Some((pool, options)) = disposable_db("abort", &seed).await? else {
            return Ok(());
        };
        let expected = oracle_fixture()?.fresh;
        stop_mid_pass_then_resume(&pool, &options, &expected.aborted, &expected.resumed, 1).await
    }

    /// Boot 1 completes a pass over card 201 and records the marker at it; the `late` cards then
    /// arrive. Boot 2 reads that marker, so its pass starts after 201. The abort lands after the
    /// first late card and the resumed pass finishes the rest.
    async fn prior_marker_case(
        label: &str,
        late: &[(u8, &str, u8)],
        expected: &OraclePriorMarker,
        resumed_copies: usize,
    ) -> Result<(), Box<dyn Error>> {
        let seed = [legacy_row(1, "First legacy card", 10)];
        let Some((pool, options)) = disposable_db(label, &seed).await? else {
            return Ok(());
        };
        let boot_one = SplitWindow::default();
        begin_split_window(&pool, &boot_one).await?;
        let (_keep_running, never_stop) = watch::channel(false);
        assert_eq!(
            backfill_legacy_cards(&pool, &boot_one, &never_stop).await?,
            Some(1),
            "boot 1 copies card 201"
        );
        assert_eq!(
            split_state(&pool).await?,
            expected.prior,
            "boot 1 records the marker at card 201"
        );
        for &(card, title, day) in late {
            sqlx::query(&legacy_row(card, title, day))
                .execute(&pool)
                .await?;
        }
        stop_mid_pass_then_resume(
            &pool,
            &options,
            &expected.aborted,
            &expected.resumed,
            resumed_copies,
        )
        .await
    }

    /// Prior marker, two late cards: the abort after 202 must leave the marker at 201 and the
    /// resumed pass must copy 203 and move the marker there.
    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn stop_after_prior_marker_keeps_marker_and_resumed_pass_completes()
    -> Result<(), Box<dyn Error>> {
        let expected = oracle_fixture()?.prior_marker;
        let late = [(2, "Second legacy card", 11), (3, "Third legacy card", 12)];
        prior_marker_case("prior", &late, &expected, 1).await
    }

    /// Prior marker, one late card: card 202 is both the first commit after boot 2 starts and the
    /// walk's only row on a short page. The post-walk signal read reports `aborted`, so the marker
    /// stays at 201; the resumed pass copies nothing and moves the marker to 202.
    #[tokio::test]
    #[ignore = "requires DATABASE_URL and SCARLETT_PARITY_DISPOSABLE_DB=yes for a fresh disposable database"]
    async fn stop_during_final_row_keeps_prior_marker_and_resumed_pass_completes()
    -> Result<(), Box<dyn Error>> {
        let expected = oracle_fixture()?.prior_marker_final_row;
        let late = [(2, "Second legacy card", 11)];
        prior_marker_case("final", &late, &expected, 0).await
    }
}
