//! Refuse partial restores rather than reseeding an already published cursor stream.
//!
//! Readiness containment: every probe runs inside one transaction that takes the
//! feed advisory lock, then relation locks in the fixed order base -> outbox ->
//! ledger before any catalog read, so trigger facts and ledger rows come from one
//! stable state instead of two snapshots. Relation waits are bounded by
//! lock_timeout, and malformed, inaccessible, busy, and vanished states become
//! explicit protocol errors instead of raw decode failures aborting startup.
use sqlx::{Acquire, PgPool, Postgres, Transaction};

const PROBE_LOCK_TIMEOUT: &str = "5s";
const PROBE_STATEMENT_TIMEOUT: &str = "30s";

const TRACE_V1: &str = include_str!("factory-observability-trace-changes-v1.sql");

#[derive(Clone, Copy)]
pub(super) enum Feed {
    Trace,
    Signal,
}

struct Spec {
    kind: &'static str,
    base: &'static str,
    outbox: &'static str,
    trigger: &'static str,
    routine: &'static str,
    ledger: &'static str,
    versions_sql: &'static str,
    lock_sql: &'static str,
    advisory_key: i64,
    migration: &'static str,
}

impl Feed {
    fn spec(self) -> Spec {
        match self {
            Self::Trace => Spec {
                kind: "trace",
                base: "public.mastra_ai_spans",
                outbox: "public.scarlett_span_changes",
                trigger: "scarlett_span_changes_root_audit",
                routine: "public.scarlett_span_changes_audit()",
                ledger: "public.scarlett_span_changes_schema",
                versions_sql: "SELECT version::bigint FROM public.scarlett_span_changes_schema ORDER BY version LIMIT 3",
                lock_sql: "LOCK TABLE public.mastra_ai_spans IN ACCESS EXCLUSIVE MODE",
                advisory_key: 7_214_013_108,
                migration: include_str!("factory-observability-trace-changes.sql"),
            },
            Self::Signal => Spec {
                kind: "signal",
                base: "public.scarlett_observability_events",
                outbox: "public.scarlett_signal_changes",
                trigger: "scarlett_signal_changes_audit",
                routine: "public.scarlett_signal_changes_audit()",
                ledger: "public.scarlett_signal_changes_schema",
                versions_sql: "SELECT version::bigint FROM public.scarlett_signal_changes_schema ORDER BY version LIMIT 3",
                lock_sql: "LOCK TABLE public.scarlett_observability_events IN ACCESS EXCLUSIVE MODE",
                advisory_key: 7_214_013_109,
                migration: include_str!("factory-observability-signal-changes.sql"),
            },
        }
    }
}

// Read the catalogs under the relation locks taken by probe_in_tx. Match the
// actual trigger's function OID and executable source, not a formatted DDL
// string, a trigger name, or whitespace-normalized PL/pgSQL with line comments.
const CATALOG: &str = "
WITH objects AS (
    SELECT to_regclass($1) AS base, to_regclass($2) AS outbox,
           to_regclass($3) AS ledger, to_regprocedure($4) AS routine
)
SELECT base IS NOT NULL AS base, outbox IS NOT NULL AS outbox,
       ledger IS NOT NULL AS ledger, routine IS NOT NULL AS routine,
       t.oid IS NOT NULL AS trigger,
       COALESCE(t.tgtype = 29 AND t.tgenabled = 'O' AND t.tgattr::text = ''
                AND t.tgqual IS NULL AND t.tgnargs = 0 AND NOT t.tgisinternal
                AND t.tgconstraint = 0 AND t.tgoldtable IS NULL AND t.tgnewtable IS NULL
                AND t.tgfoid = p.oid AND lang.lanname = 'plpgsql'
                AND p.prorettype = 'pg_catalog.trigger'::regtype AND NOT p.prosecdef
                AND p.proconfig = ARRAY['search_path=pg_catalog'], false) AS valid_trigger,
       p.prosrc AS function_body,
       EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = objects.outbox
               AND a.attname = 'removed' AND NOT a.attisdropped) AS removed,
       EXISTS (SELECT 1 FROM pg_attribute a JOIN pg_attrdef d
                    ON d.adrelid = a.attrelid AND d.adnum = a.attnum
               WHERE a.attrelid = objects.outbox AND a.attname = 'removed' AND NOT a.attisdropped
                 AND a.atttypid = 'pg_catalog.bool'::regtype AND a.attnotnull
                 AND pg_get_expr(d.adbin, d.adrelid) = 'false') AS valid_removed
FROM objects
LEFT JOIN pg_trigger t ON t.tgrelid = objects.base AND t.tgname = $5
LEFT JOIN pg_proc p ON p.oid = objects.routine
LEFT JOIN pg_language lang ON lang.oid = p.prolang";

#[derive(sqlx::FromRow)]
struct Resolved {
    base: bool,
    outbox: bool,
    ledger: bool,
}

// Resolve relations before locking so missing tables (pristine installs) skip
// their locks instead of failing the probe.
const RESOLVE: &str = "
SELECT to_regclass($1) IS NOT NULL AS base,
       to_regclass($2) IS NOT NULL AS outbox,
       to_regclass($3) IS NOT NULL AS ledger";

// Validate the ledger column shape before reading version rows: a missing or
// non-integer column must surface as an explicit recovery error, not a sqlx
// decode failure that bypasses the startup diagnostic.
const LEDGER_SHAPE: &str = "
SELECT t.typname
FROM pg_attribute a
JOIN pg_type t ON t.oid = a.atttypid
WHERE a.attrelid = to_regclass($1) AND a.attname = 'version' AND NOT a.attisdropped";

#[derive(sqlx::FromRow)]
struct Catalog {
    base: bool,
    outbox: bool,
    ledger: bool,
    routine: bool,
    trigger: bool,
    valid_trigger: bool,
    function_body: Option<String>,
    removed: bool,
    valid_removed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Pristine,
    Legacy,
    Ready,
}

fn compiled_body(sql: &str) -> Option<&str> {
    let (_, rest) = sql.split_once("AS $$")?;
    rest.split_once("$$").map(|(body, _)| body)
}

fn protocol(message: String) -> sqlx::Error {
    sqlx::Error::Protocol(message)
}

fn before_versions(catalog: &Catalog, spec: &Spec) -> Result<Option<State>, sqlx::Error> {
    let kind = spec.kind;
    if !catalog.base {
        return Err(protocol(format!(
            "{} absent; {kind} feed install fails closed",
            spec.base
        )));
    }
    match (catalog.ledger, catalog.outbox) {
        (true, true) => Ok(None),
        (false, false) if !(catalog.trigger || catalog.routine) => Ok(Some(State::Pristine)),
        (false, false) => Err(protocol(format!(
            "{kind} trigger or function surviving with both change tables missing"
        ))),
        (true, false) => Err(protocol(format!(
            "{kind} outbox missing despite an existing migration ledger; restore the outbox to preserve issued cursors"
        ))),
        (false, true) => Err(protocol(format!(
            "{kind} migration ledger missing despite an existing outbox; restore the ledger to preserve issued cursors"
        ))),
    }
}

fn installed_state(
    feed: Feed,
    spec: &Spec,
    catalog: &Catalog,
    versions: &[i64],
) -> Result<State, sqlx::Error> {
    let body = catalog.function_body.as_deref();
    let matches = |sql| compiled_body(sql).is_some_and(|expected| body == Some(expected));
    match (feed, versions) {
        (Feed::Trace, [1]) if catalog.valid_trigger && !catalog.removed && matches(TRACE_V1) => {
            Ok(State::Legacy)
        }
        (Feed::Trace, [1, 2])
            if catalog.valid_trigger && catalog.valid_removed && matches(spec.migration) =>
        {
            Ok(State::Ready)
        }
        (Feed::Signal, [1]) if catalog.valid_trigger && matches(spec.migration) => Ok(State::Ready),
        (Feed::Trace, [1] | [1, 2]) | (Feed::Signal, [1]) => Err(protocol(format!(
            "{} ledger {versions:?} has an invalid capture trigger, function, or outbox shape",
            spec.kind
        ))),
        _ => Err(protocol(format!(
            "{} ledger version set {versions:?} is not supported",
            spec.kind
        ))),
    }
}

fn sql_code(error: &sqlx::Error) -> Option<String> {
    match error {
        sqlx::Error::Database(db) => db.code().map(|code| code.into_owned()),
        _ => None,
    }
}

// Map bounded-wait and access failures to explicit startup diagnostics while
// retaining the underlying database detail where it is actionable.
fn probe_error(error: sqlx::Error, spec: &Spec, stage: &str) -> sqlx::Error {
    let code = sql_code(&error);
    let kind = spec.kind;
    let message = match code.as_deref() {
        Some("55P03") => format!(
            "{kind} feed readiness {stage} is busy: a writer or restore holds a required relation lock; retry after it commits"
        ),
        Some("57014") => format!(
            "{kind} feed readiness {stage} was cancelled by statement_timeout; retry startup"
        ),
        Some("42501") => format!(
            "{kind} feed readiness {stage} is inaccessible: {error}"
        ),
        Some("42P01") => format!(
            "{kind} feed readiness {stage} vanished during the check: {error}"
        ),
        _ => return error,
    };
    protocol(message)
}

// One consistent readiness state: advisory lock first (unbounded; a competing
// installer holds it for its whole migration), then bounded relation locks in
// the documented order base -> outbox -> ledger, then all catalog and ledger
// reads. The ledger is locked ACCESS EXCLUSIVE because ROW EXCLUSIVE seed and
// restore writes do not conflict with ACCESS SHARE and could otherwise split
// the catalog statement from the version statement.
async fn probe_in_tx(
    connection: &mut sqlx::PgConnection,
    feed: Feed,
    spec: &Spec,
) -> Result<State, sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(spec.advisory_key)
        .execute(&mut *connection)
        .await?;
    sqlx::query(&format!("SET LOCAL lock_timeout = '{PROBE_LOCK_TIMEOUT}'"))
        .execute(&mut *connection)
        .await?;
    sqlx::query(&format!("SET LOCAL statement_timeout = '{PROBE_STATEMENT_TIMEOUT}'"))
        .execute(&mut *connection)
        .await?;
    sqlx::query("SAVEPOINT readiness_locks")
        .execute(&mut *connection)
        .await?;
    let mut resolved = resolve_relations(&mut *connection, spec).await?;
    match lock_feed_relations(&mut *connection, spec, &resolved).await {
        Ok(()) => {
            sqlx::query("RELEASE SAVEPOINT readiness_locks")
                .execute(&mut *connection)
                .await?;
        }
        // A restore can commit between resolve and lock; a failed lock aborts
        // the read-committed transaction, so roll back to the savepoint and
        // re-resolve once so the catalog classifies the vanished relation with
        // its pinned message.
        Err((stage, error)) if sql_code(&error).as_deref() == Some("42P01") => {
            sqlx::query("ROLLBACK TO SAVEPOINT readiness_locks")
                .execute(&mut *connection)
                .await?;
            resolved = resolve_relations(&mut *connection, spec).await?;
            lock_feed_relations(&mut *connection, spec, &resolved)
                .await
                .map_err(|(_, lock_error)| probe_error(lock_error, spec, &stage))?;
        }
        Err((stage, error)) => return Err(probe_error(error, spec, &stage)),
    }
    let catalog = sqlx::query_as::<_, Catalog>(CATALOG)
        .bind(spec.base)
        .bind(spec.outbox)
        .bind(spec.ledger)
        .bind(spec.routine)
        .bind(spec.trigger)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "catalog check"))?;
    if let Some(state) = before_versions(&catalog, spec)? {
        return Ok(state);
    }
    if !resolved.ledger {
        // Pristine or partial restores classify from the catalog alone; the
        // version shape check belongs to feeds that actually have a ledger.
        return installed_state(feed, spec, &catalog, &[]);
    }
    let version_type = sqlx::query_scalar::<_, String>(LEDGER_SHAPE)
        .bind(spec.ledger)
        .fetch_optional(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "ledger shape check"))?
        .ok_or_else(|| {
            protocol(format!(
                "{} ledger {} has no version column; restore the versioned ledger schema to preserve issued cursors",
                spec.kind, spec.ledger
            ))
        })?;
    if !matches!(version_type.as_str(), "int2" | "int4" | "int8") {
        return Err(protocol(format!(
            "{} ledger version column is {version_type}; expected an integer version column",
            spec.kind
        )));
    }
    let versions = sqlx::query_scalar::<_, i64>(spec.versions_sql)
        .fetch_all(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "ledger version check"))?;
    installed_state(feed, spec, &catalog, &versions)
}

async fn resolve_relations(
    connection: &mut sqlx::PgConnection,
    spec: &Spec,
) -> Result<Resolved, sqlx::Error> {
    sqlx::query_as(RESOLVE)
        .bind(spec.base)
        .bind(spec.outbox)
        .bind(spec.ledger)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "catalog resolve"))
}

// Returns the failing stage alongside the raw error so the caller can decide
// between the 42P01 re-resolve fallback and stage-specific diagnostics.
async fn lock_feed_relations(
    connection: &mut sqlx::PgConnection,
    spec: &Spec,
    resolved: &Resolved,
) -> Result<(), (String, sqlx::Error)> {
    if resolved.base {
        sqlx::query(&format!("LOCK TABLE {} IN ACCESS SHARE MODE", spec.base))
            .execute(&mut *connection)
            .await
            .map_err(|error| ("base table lock".to_owned(), error))?;
    }
    if resolved.outbox {
        sqlx::query(&format!("LOCK TABLE {} IN ACCESS SHARE MODE", spec.outbox))
            .execute(&mut *connection)
            .await
            .map_err(|error| ("outbox lock".to_owned(), error))?;
    }
    if resolved.ledger {
        sqlx::query(&format!("LOCK TABLE {} IN ACCESS EXCLUSIVE MODE", spec.ledger))
            .execute(&mut *connection)
            .await
            .map_err(|error| ("ledger lock".to_owned(), error))?;
    }
    Ok(())
}

async fn probe(
    connection: &mut sqlx::PgConnection,
    feed: Feed,
    spec: &Spec,
) -> Result<State, sqlx::Error> {
    let mut tx = connection.begin().await?;
    // Installer pools default to repeatable read, whose snapshot can predate a
    // competing installer's commit while to_regclass reads the fresh relcache.
    // Read committed keeps resolve, locks, catalog, shape, and versions in one
    // consistent view taken under the held locks.
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    match probe_in_tx(&mut tx, feed, spec).await {
        Ok(state) => {
            tx.commit().await?;
            Ok(state)
        }
        Err(error) => {
            let _ = tx.rollback().await;
            Err(error)
        }
    }
}

async fn install_locked(
    tx: &mut Transaction<'_, Postgres>,
    feed: Feed,
    spec: &Spec,
) -> Result<(), sqlx::Error> {
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut **tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(spec.advisory_key)
        .execute(&mut **tx)
        .await?;
    // Soft probe before any writer lock so a healthy restart never pays the
    // base-table ACCESS EXCLUSIVE. Its relation locks live in a savepoint and
    // are released before the writer lock below (advisory -> base -> outbox ->
    // ledger). The probe sees the previous installer's commit.
    sqlx::query("SAVEPOINT readiness_probe").execute(&mut **tx).await?;
    let state = probe_in_tx(&mut **tx, feed, spec).await;
    sqlx::query("ROLLBACK TO SAVEPOINT readiness_probe")
        .execute(&mut **tx)
        .await?;
    if state? == State::Ready {
        return Ok(());
    }
    sqlx::query(spec.lock_sql).execute(&mut **tx).await?;
    // A restore can have committed while we waited for the base lock. Recheck
    // under the writer lock with outbox and ledger locks held: catalog facts
    // and ledger rows then come from one stable state.
    if probe_in_tx(&mut **tx, feed, spec).await? != State::Ready {
        // The probe bounded its reads; the migration backfill gets the full budget.
        sqlx::query("SET LOCAL statement_timeout = 0")
            .execute(&mut **tx)
            .await?;
        sqlx::raw_sql(spec.migration).execute(&mut **tx).await?;
    }
    Ok(())
}

pub(super) async fn install(pool: &PgPool, feed: Feed) -> Result<(), sqlx::Error> {
    let spec = feed.spec();
    if probe(&mut *pool.acquire().await?, feed, &spec).await? == State::Ready {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    match install_locked(&mut tx, feed, &spec).await {
        Ok(()) => tx.commit().await,
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
