//! Refuse partial restores rather than reseeding an already published cursor stream.
//!
//! Readiness containment: every probe runs inside one transaction that sets its
//! bounds first, takes the feed advisory lock, locks relations in the fixed
//! order base (ACCESS EXCLUSIVE, which fences trigger-metadata writers that
//! ACCESS SHARE does not) -> outbox -> ledger with a small fixed retry cap for
//! 42P01, then classifies with one vetted statement chosen by resolved
//! presence: the ledger statement reads trigger facts, ledger shape, and
//! versions from a single snapshot under the held locks; the catalog-only
//! statement handles absent ledgers, whose literal cannot be planned. Presence
//! drift between the lock plan and execution is a refusal, never a silent
//! migration; malformed, inaccessible, busy, vanished, and drifted states
//! become explicit retryable protocol diagnostics instead of raw decode
//! failures aborting startup.
use sqlx::{Acquire, PgPool, Postgres, Transaction};

const PROBE_LOCK_TIMEOUT: &str = "5s";
const PROBE_STATEMENT_TIMEOUT: &str = "30s";
const MIGRATION_STATEMENT_TIMEOUT: &str = "300s";
// Fixed cap on lock retries after a 42P01 or presence drift between resolve,
// locking, and classification.
const LOCK_RETRIES: usize = 2;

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
    classify_ledger_sql: String,
    lock_sql: &'static str,
    advisory_key: i64,
    migration: &'static str,
}

impl Feed {
    fn spec(self) -> Spec {
        match self {
            Self::Trace => {
                let ledger = "public.scarlett_span_changes_schema";
                Spec {
                    kind: "trace",
                    base: "public.mastra_ai_spans",
                    outbox: "public.scarlett_span_changes",
                    trigger: "scarlett_span_changes_root_audit",
                    routine: "public.scarlett_span_changes_audit()",
                    ledger,
                    classify_ledger_sql: CATALOG_LEDGER.replace("{ledger}", ledger),
                    lock_sql: "LOCK TABLE public.mastra_ai_spans IN ACCESS EXCLUSIVE MODE",
                    advisory_key: 7_214_013_108,
                    migration: include_str!("factory-observability-trace-changes.sql"),
                }
            }
            Self::Signal => {
                let ledger = "public.scarlett_signal_changes_schema";
                Spec {
                    kind: "signal",
                    base: "public.scarlett_observability_events",
                    outbox: "public.scarlett_signal_changes",
                    trigger: "scarlett_signal_changes_audit",
                    routine: "public.scarlett_signal_changes_audit()",
                    ledger,
                    classify_ledger_sql: CATALOG_LEDGER.replace("{ledger}", ledger),
                    lock_sql: "LOCK TABLE public.scarlett_observability_events IN ACCESS EXCLUSIVE MODE",
                    advisory_key: 7_214_013_109,
                    migration: include_str!("factory-observability-signal-changes.sql"),
                }
            }
        }
    }
}

// Catalog-only classification for feeds without a resolved ledger. The ledger
// literal cannot be planned when the table is absent (PostgreSQL resolves both
// CASE branches at plan time), so shape and versions come back NULL/empty and
// the before_versions arms plus installed_state classify from catalog facts.
// Match the actual trigger's function OID and executable source, not a
// formatted DDL string, a trigger name, or whitespace-normalized PL/pgSQL with
// line comments.
const CATALOG_CORE: &str = "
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
                 AND pg_get_expr(d.adbin, d.adrelid) = 'false') AS valid_removed,
       NULL::text AS version_type,
       ARRAY[]::bigint[] AS versions
FROM objects
LEFT JOIN pg_trigger t ON t.tgrelid = objects.base AND t.tgname = $5
LEFT JOIN pg_proc p ON p.oid = objects.routine
LEFT JOIN pg_language lang ON lang.oid = p.prolang";

// Full classification when the ledger resolved present: trigger facts, ledger
// shape, and versions in one statement and one snapshot under the held locks.
// Base ACCESS EXCLUSIVE fences trigger-metadata writers (ACCESS SHARE does not
// conflict with ROW EXCLUSIVE), ledger ACCESS EXCLUSIVE fences ledger writers
// and DDL, outbox ACCESS SHARE fences outbox DDL. The version rows cast only
// for integer shapes; a text or missing column classifies explicitly from
// version_type instead of failing the cast. The `{ledger}` placeholder is
// substituted with replace() because format! requires a string literal.
const CATALOG_LEDGER: &str = "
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
                 AND pg_get_expr(d.adbin, d.adrelid) = 'false') AS valid_removed,
       shape.version_type AS version_type,
      CASE WHEN shape.version_type IN ('smallint', 'integer', 'bigint') THEN
        (SELECT COALESCE(array_agg((to_jsonb(x)->>'version')::bigint
                                   ORDER BY (to_jsonb(x)->>'version')::bigint),
                        '{}'::bigint[])
         FROM {ledger} x)
      ELSE ARRAY[]::bigint[] END AS versions
FROM objects
LEFT JOIN pg_trigger t ON t.tgrelid = objects.base AND t.tgname = $5
LEFT JOIN pg_proc p ON p.oid = objects.routine
LEFT JOIN pg_language lang ON lang.oid = p.prolang
LEFT JOIN LATERAL (
    SELECT a.atttypid::regtype::text AS version_type
    FROM pg_attribute a
    WHERE a.attrelid = objects.ledger AND a.attname = 'version' AND NOT a.attisdropped
    LIMIT 1
) shape ON true";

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
    version_type: Option<String>,
    versions: Vec<i64>,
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

// Map bounded-wait and access failures to explicit retryable startup
// diagnostics while retaining the underlying database detail where it is
// actionable.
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
        Some("42501") => format!("{kind} feed readiness {stage} is inaccessible: {error}"),
        Some("42P01") => {
            format!("{kind} feed readiness {stage} vanished during the check: {error}")
        }
        _ => return error,
    };
    protocol(message)
}

// One consistent readiness state: bounds first so every wait below is bounded,
// advisory lock (a competing installer holds it for its whole migration), then
// a two-phase lock plan. Phase one resolves and locks the base table under
// ACCESS EXCLUSIVE, which fences trigger-metadata writers (ACCESS SHARE does
// not conflict with ROW EXCLUSIVE). Phase two resolves outbox/ledger presence
// under that base fence and locks them, so the lock plan and the chosen
// classification statement reflect state committed by a competing installer or
// restore while we waited. A fixed retry cap handles 42P01 races; presence
// drift between the fenced resolve and the classify statement is a refusal.
async fn probe_in_tx(
    connection: &mut sqlx::PgConnection,
    feed: Feed,
    spec: &Spec,
) -> Result<State, sqlx::Error> {
    sqlx::query(&format!("SET LOCAL lock_timeout = '{PROBE_LOCK_TIMEOUT}'"))
        .execute(&mut *connection)
        .await?;
    sqlx::query(&format!(
        "SET LOCAL statement_timeout = '{PROBE_STATEMENT_TIMEOUT}'"
    ))
    .execute(&mut *connection)
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(spec.advisory_key)
        .execute(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "feed advisory lock"))?;

    // Phase one: base presence decides the base lock; a 42P01 race re-resolves
    // within the fixed cap.
    let mut base_resolved = resolve_relations(&mut *connection, spec).await?;
    for attempt in 0..=LOCK_RETRIES {
        sqlx::query("SAVEPOINT base_lock")
            .execute(&mut *connection)
            .await?;
        match lock_base(&mut *connection, spec, base_resolved.base).await {
            Ok(()) => {
                sqlx::query("RELEASE SAVEPOINT base_lock")
                    .execute(&mut *connection)
                    .await?;
                break;
            }
            Err((_stage, error))
                if sql_code(&error).as_deref() == Some("42P01") && attempt < LOCK_RETRIES =>
            {
                sqlx::query("ROLLBACK TO SAVEPOINT base_lock")
                    .execute(&mut *connection)
                    .await?;
                base_resolved = resolve_relations(&mut *connection, spec).await?;
                continue;
            }
            Err((stage, error)) => return Err(probe_error(error, spec, &stage)),
        }
    }

    // Phase two: resolve outbox/ledger under the base fence and lock them in
    // fixed order. Resolving here means a migration committed while we waited
    // for the base lock is already reflected in the lock plan.
    let mut resolved = resolve_relations(&mut *connection, spec).await?;
    for attempt in 0..=LOCK_RETRIES {
        sqlx::query("SAVEPOINT readiness_locks")
            .execute(&mut *connection)
            .await?;
        match lock_outbox_ledger(&mut *connection, spec, &resolved).await {
            Ok(()) => {
                sqlx::query("RELEASE SAVEPOINT readiness_locks")
                    .execute(&mut *connection)
                    .await?;
                break;
            }
            Err((_stage, error))
                if sql_code(&error).as_deref() == Some("42P01") && attempt < LOCK_RETRIES =>
            {
                sqlx::query("ROLLBACK TO SAVEPOINT readiness_locks")
                    .execute(&mut *connection)
                    .await?;
                resolved = resolve_relations(&mut *connection, spec).await?;
                continue;
            }
            Err((stage, error)) => return Err(probe_error(error, spec, &stage)),
        }
    }

    // The ledger literal can only be planned when the ledger resolved present;
    // otherwise use the catalog-only statement with the same classifier inputs.
    let catalog = if resolved.ledger {
        sqlx::query_as::<_, Catalog>(spec.classify_ledger_sql.as_str())
            .bind(spec.base)
            .bind(spec.outbox)
            .bind(spec.ledger)
            .bind(spec.routine)
            .bind(spec.trigger)
            .fetch_one(&mut *connection)
            .await
            .map_err(|error| probe_error(error, spec, "catalog check"))?
    } else {
        sqlx::query_as::<_, Catalog>(CATALOG_CORE)
            .bind(spec.base)
            .bind(spec.outbox)
            .bind(spec.ledger)
            .bind(spec.routine)
            .bind(spec.trigger)
            .fetch_one(&mut *connection)
            .await
            .map_err(|error| probe_error(error, spec, "catalog check"))?
    };
    // Presence changed after the fenced lock plan: refuse rather than classify
    // or migrate against a state the locks were never taken for.
    if catalog.base != base_resolved.base
        || catalog.outbox != resolved.outbox
        || catalog.ledger != resolved.ledger
    {
        return Err(protocol(format!(
            "{} feed presence changed after the lock plan (resolved base={} outbox={} ledger={}, classified base={} outbox={} ledger={}); retry startup",
            spec.kind,
            base_resolved.base,
            resolved.outbox,
            resolved.ledger,
            catalog.base,
            catalog.outbox,
            catalog.ledger
        )));
    }
    if let Some(state) = before_versions(&catalog, spec)? {
        return Ok(state);
    }
    if catalog.ledger {
        let version_type = catalog.version_type.clone().ok_or_else(|| {
            protocol(format!(
                "{} ledger {} has no version column; restore the versioned ledger schema to preserve issued cursors",
                spec.kind, spec.ledger
            ))
        })?;
        // regtype::text renders display names, not typname.
        if !matches!(version_type.as_str(), "smallint" | "integer" | "bigint") {
            return Err(protocol(format!(
                "{} ledger version column is {version_type}; expected an integer version column",
                spec.kind
            )));
        }
    }
    installed_state(feed, spec, &catalog, &catalog.versions)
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
// between the bounded retry and stage-specific diagnostics.
async fn lock_base(
    connection: &mut sqlx::PgConnection,
    spec: &Spec,
    base_present: bool,
) -> Result<(), (String, sqlx::Error)> {
    // ACCESS EXCLUSIVE fences every writer mode (ROW EXCLUSIVE included) so
    // trigger-metadata writers cannot split the lock plan from classification.
    if base_present {
        sqlx::query(&format!(
            "LOCK TABLE {} IN ACCESS EXCLUSIVE MODE",
            spec.base
        ))
        .execute(&mut *connection)
        .await
        .map_err(|error| ("base table lock".to_owned(), error))?;
    }
    Ok(())
}

async fn lock_outbox_ledger(
    connection: &mut sqlx::PgConnection,
    spec: &Spec,
    resolved: &Resolved,
) -> Result<(), (String, sqlx::Error)> {
    // Outbox ACCESS SHARE fences outbox DDL; ledger ACCESS EXCLUSIVE fences
    // ledger writers and DDL. Resolved under the base fence, so a migration
    // committed while waiting for the base lock is already reflected here.
    if resolved.outbox {
        sqlx::query(&format!("LOCK TABLE {} IN ACCESS SHARE MODE", spec.outbox))
            .execute(&mut *connection)
            .await
            .map_err(|error| ("outbox lock".to_owned(), error))?;
    }
    if resolved.ledger {
        sqlx::query(&format!(
            "LOCK TABLE {} IN ACCESS EXCLUSIVE MODE",
            spec.ledger
        ))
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
    // Read committed keeps the classification statement's snapshot consistent
    // with the locks held around it.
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
    // Bounds precede the advisory wait so even the advisory lock is bounded.
    sqlx::query(&format!("SET LOCAL lock_timeout = '{PROBE_LOCK_TIMEOUT}'"))
        .execute(&mut **tx)
        .await?;
    sqlx::query(&format!(
        "SET LOCAL statement_timeout = '{PROBE_STATEMENT_TIMEOUT}'"
    ))
    .execute(&mut **tx)
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(spec.advisory_key)
        .execute(&mut **tx)
        .await
        .map_err(|error| probe_error(error, spec, "feed advisory lock"))?;
    // Classification before any writer lock so a healthy restart never pays
    // the base-table ACCESS EXCLUSIVE. A classification error propagates: no
    // state-changing DDL runs against an unclassified feed.
    let state = probe_in_tx(&mut **tx, feed, spec).await?;
    if state == State::Ready {
        return Ok(());
    }
    sqlx::query(spec.lock_sql).execute(&mut **tx).await?;
    // A restore can have committed while we waited for the base lock. The
    // recheck runs under the writer lock as one classification statement; its
    // errors propagate (fail closed, no silent migration) and only a
    // non-Ready classification may mutate state.
    if probe_in_tx(&mut **tx, feed, spec).await? != State::Ready {
        // Explicit bounded budget for the migration backfill; never unbounded,
        // and a timeout surfaces as a retryable diagnostic.
        sqlx::query(&format!(
            "SET LOCAL statement_timeout = '{MIGRATION_STATEMENT_TIMEOUT}'"
        ))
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
