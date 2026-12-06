//! Split placement relations for the local PATCH route. Public card IDs, not
//! the underlying work IDs, form the graph.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};

use sqlx::{PgConnection, PgPool, Postgres, Transaction};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Relation {
    Valid,
    Legacy,
    Invalid(&'static str),
}

const NOT_FOUND: &str = "Related work item not found in this project.";
const SELF_RELATION: &str = "A work item cannot relate to itself.";
const NEW_CYCLE: &str = "This relationship would create a cycle.";
const EXISTING_CYCLE: &str = "The related work item chain contains a cycle.";

type ProjectLocks = HashMap<(String, String), Weak<AsyncMutex<()>>>;
static LOCKS: LazyLock<Mutex<ProjectLocks>> = LazyLock::new(Mutex::default);

fn project_lock(org: &str, project: &str) -> Arc<AsyncMutex<()>> {
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    let key = (org.to_owned(), project.to_owned());
    if let Some(lock) = locks.get(&key).and_then(Weak::upgrade) {
        return lock;
    }
    locks.retain(|_, lock| lock.strong_count() != 0);
    let lock = Arc::new(AsyncMutex::new(()));
    locks.insert(key, Arc::downgrade(&lock));
    lock
}

pub(super) async fn begin(
    pool: &PgPool,
    org: &str,
    project: &str,
) -> Result<(OwnedMutexGuard<()>, Transaction<'static, Postgres>), sqlx::Error> {
    // Acquire the process-local project lock before opening the transaction, so
    // a waiting relation writer never reads from its predecessor's old snapshot.
    let guard = project_lock(org, project).lock_owned().await;
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL SERIALIZABLE")
        .execute(&mut *tx)
        .await?;
    Ok((guard, tx))
}

pub(super) async fn needs_legacy_card(
    conn: &mut PgConnection,
    org: &str,
    id: &str,
) -> Result<bool, sqlx::Error> {
    let legacy: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(&mut *conn)
        .await?;
    if !legacy {
        return Ok(false);
    }
    // PATCH 404s when #serves cannot resolve the legacy card's project (board-work-items.js:381-385).
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM work_items w \
           JOIN factory_projects p ON p.org_id = w.org_id AND p.id::text = w.factory_project_id \
         WHERE w.org_id = $1 AND w.id = $2::uuid \
           AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.id = w.id) \
           AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id = w.id))",
    )
    .bind(org)
    .bind(id)
    .fetch_one(conn)
    .await
}

pub(super) async fn validate(
    conn: &mut PgConnection,
    org: &str,
    project: &str,
    current: &str,
    parent: &str,
) -> Result<Relation, sqlx::Error> {
    let graph = sqlx::query_as::<_, (String, Option<String>)>(
        "SELECT id::text, parent_board_item_id FROM factory_board_items \
         WHERE org_id = $1 AND factory_project_id = $2",
    )
    .bind(org)
    .bind(project)
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect::<HashMap<_, _>>();
    if !graph.contains_key(parent) && needs_legacy_card(conn, org, parent).await? {
        // The source attempts a targeted copy by org/card ID before validating
        // project membership; never convert an uncopied parent to native 400.
        return Ok(Relation::Legacy);
    }
    Ok(match validate_graph(&graph, current, parent) {
        Ok(()) => Relation::Valid,
        Err(message) => Relation::Invalid(message),
    })
}

fn validate_graph(
    graph: &HashMap<String, Option<String>>,
    current: &str,
    parent: &str,
) -> Result<(), &'static str> {
    if !graph.contains_key(parent) {
        return Err(NOT_FOUND);
    }
    if current == parent {
        return Err(SELF_RELATION);
    }
    let mut visited = HashSet::new();
    let mut cursor = parent;
    while let Some(next) = graph
        .get(cursor)
        .and_then(Option::as_deref)
        .filter(|id| !id.is_empty())
    {
        if next == current {
            return Err(NEW_CYCLE);
        }
        if !visited.insert(cursor) {
            return Err(EXISTING_CYCLE);
        }
        cursor = next;
    }
    Ok(())
}
