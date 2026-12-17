//! Refuse partial restores rather than reseeding an already published cursor
//! stream.
//!
//! Readiness is one read-only, reject-only classification per feed under a
//! bounded advisory lock: catalog facts, ledger shape (version column type by
//! `pg_attribute.atttypid` OID), relation kinds (`pg_class.relkind = 'r'`), and
//! up to three ledger version rows read from the qualified actual `version`
//! column (duplicates and NULLs retained for rejection). A healthy `Ready`
//! feed takes no relation lock and needs only SELECT privilege on the feed
//! relations; the base writer lock is taken only when a mutation may be needed.
//!
//! Mutation path: after the advisory lock and a first non-Ready classification,
//! the installer takes base ACCESS EXCLUSIVE (fencing trigger-metadata writers
//! that ACCESS SHARE does not), outbox ACCESS SHARE, and ledger ACCESS EXCLUSIVE
//! in fixed order, reclassifies under those locks with a `pg_locks` OID identity
//! fence (a same-name replacement that re-resolves to a different relation than
//! the one locked is a refusal, not a migration), and only then mutates: first
//! install seeds once through the version marker; a verified trace `[1]` runs an
//! upgrade script that can never seed.
//!
//! External restore coordination contract: install refuses drifted, partial,
//! malformed, busy, vanished, and inaccessible states with explicit retryable
//! diagnostics. It does not promise safety against arbitrary uncoordinated
//! same-name schema replacement beyond the OID identity fence and the locked
//! relation kinds; a restore that swaps relations without holding a compatible
//! fence is refused at reclassification, not silently migrated over.
use sqlx::PgPool;

const PROBE_LOCK_TIMEOUT: &str = "5s";
const PROBE_STATEMENT_TIMEOUT: &str = "30s";
const MIGRATION_STATEMENT_TIMEOUT: &str = "300s";
// Fixed cap on lock retries after a 42P01 between resolve and lock.
const LOCK_RETRIES: usize = 2;
// Integer-family version column type OIDs: smallint=21, integer=23, bigint=26.
const VERSION_TYPE_SMALLINT: i32 = 21;
const VERSION_TYPE_INTEGER: i32 = 23;
const VERSION_TYPE_BIGINT: i32 = 20;
const VERSION_TYPE_TEXT: i32 = 25;

const TRACE_V1: &str = include_str!("factory-observability-trace-changes-v1.sql");
const TRACE_UPGRADE: &str = include_str!("factory-observability-trace-changes-upgrade.sql");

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
    lock_sql: &'static str,
    advisory_key: i64,
    // Full install that seeds current roots/signals once via the version-1
    // marker. Only run for a verified pristine feed.
    migration: &'static str,
    // Upgrade that never seeds; only run for a verified trace `[1]` legacy feed.
    upgrade: Option<&'static str>,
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
                lock_sql: "LOCK TABLE public.mastra_ai_spans IN ACCESS EXCLUSIVE MODE",
                advisory_key: 7_214_013_108,
                migration: include_str!("factory-observability-trace-changes.sql"),
                upgrade: Some(TRACE_UPGRADE),
            },
            Self::Signal => Spec {
                kind: "signal",
                base: "public.scarlett_observability_events",
                outbox: "public.scarlett_signal_changes",
                trigger: "scarlett_signal_changes_audit",
                routine: "public.scarlett_signal_changes_audit()",
                ledger: "public.scarlett_signal_changes_schema",
                lock_sql: "LOCK TABLE public.scarlett_observability_events IN ACCESS EXCLUSIVE MODE",
                advisory_key: 7_214_013_109,
                migration: include_str!("factory-observability-signal-changes.sql"),
                upgrade: None,
            },
        }
    }
}

// Catalog-only classification for a feed whose ledger resolved absent. The
// ledger literal cannot be planned when the table is absent, so shape and
// versions come back NULL/empty and classification proceeds from catalog facts.
// Match the actual trigger's function OID and executable source, not a formatted
// DDL string, a trigger name, or whitespace-normalized PL/pgSQL.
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
                 AND a.atttypid = 'pg_catalog.bool'::regtype AND a.attisdropped = false
                 AND a.attnotnull AND pg_get_expr(d.adbin, d.adrelid) = 'false') AS valid_removed,
       NULL::int AS version_type,
       ARRAY[]::bigint[] AS versions,
       objects.outbox::oid::int AS outbox_oid,
       objects.ledger::oid::int AS ledger_oid,
       EXISTS (SELECT 1 FROM pg_locks pl
               JOIN pg_class lc ON lc.oid = pl.relation
               WHERE pl.pid = pg_backend_pid() AND pl.locktype = 'relation' AND pl.granted
                 AND lc.relnamespace <> (SELECT oid FROM pg_namespace WHERE nspname = 'pg_catalog')
                 AND lc.relkind = 'r'
                 AND pl.relation IS DISTINCT FROM objects.base
                 AND pl.relation IS DISTINCT FROM objects.outbox
                 AND pl.relation IS DISTINCT FROM objects.ledger) AS identity_drift,
       EXISTS (SELECT 1 FROM pg_class c
               WHERE c.oid IN (objects.base, objects.outbox, objects.ledger)
                 AND c.relkind <> 'r') AS non_plain
FROM objects
LEFT JOIN pg_trigger t ON t.tgrelid = objects.base AND t.tgname = $5
LEFT JOIN pg_proc p ON p.oid = objects.routine
LEFT JOIN pg_language lang ON lang.oid = p.prolang";

// Full classification when the ledger resolved present. Reads the qualified
// actual `version` column (alias-qualified so an extra same-named whole-row
// column cannot shadow it), bounded to three rows with duplicates and NULLs
// retained, casts only for the integer type family validated by atttypid OID,
// and fences relation identity against the locks actually held.
const CATALOG_LEDGER: &str = "
WITH objects AS (
    SELECT to_regclass($1) AS base, to_regclass($2) AS outbox,
           to_regclass($3) AS ledger, to_regprocedure($4) AS routine
),
shape AS (
    SELECT a.atttypid::int AS version_type
    FROM objects
    JOIN pg_attribute a ON a.attrelid = objects.ledger AND a.attname = 'version' AND NOT a.attisdropped
    LIMIT 1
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
                 AND a.atttypid = 'pg_catalog.bool'::regtype AND a.attisdropped = false
                 AND a.attnotnull AND pg_get_expr(d.adbin, d.adrelid) = 'false') AS valid_removed,
       shape.version_type AS version_type,
       objects.outbox::oid::int AS outbox_oid,
       objects.ledger::oid::int AS ledger_oid,
       CASE WHEN shape.version_type IN (20, 21, 23) THEN
        (SELECT COALESCE(array_agg(r.version ORDER BY r.version), ARRAY[]::bigint[])
         FROM (SELECT ((row_to_json(l.*)->>'version'))::bigint AS version
               FROM {ledger} l
               ORDER BY ((row_to_json(l.*)->>'version'))::bigint
               LIMIT 3) r)
       ELSE ARRAY[]::bigint[] END AS versions,
       EXISTS (SELECT 1 FROM pg_locks pl
               JOIN pg_class lc ON lc.oid = pl.relation
               WHERE pl.pid = pg_backend_pid() AND pl.locktype = 'relation' AND pl.granted
                 AND lc.relnamespace <> (SELECT oid FROM pg_namespace WHERE nspname = 'pg_catalog')
                 AND lc.relkind = 'r'
                 AND pl.relation IS DISTINCT FROM objects.base
                 AND pl.relation IS DISTINCT FROM objects.outbox
                 AND pl.relation IS DISTINCT FROM objects.ledger) AS identity_drift,
       EXISTS (SELECT 1 FROM pg_class c
               WHERE c.oid IN (objects.base, objects.outbox, objects.ledger)
                 AND c.relkind <> 'r') AS non_plain
FROM objects
LEFT JOIN pg_trigger t ON t.tgrelid = objects.base AND t.tgname = $5
LEFT JOIN pg_proc p ON p.oid = objects.routine
LEFT JOIN pg_language lang ON lang.oid = p.prolang
LEFT JOIN shape ON true";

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
    version_type: Option<i32>,
    versions: Vec<Option<i64>>,
    identity_drift: bool,
    non_plain: bool,
    outbox_oid: Option<i32>,
    ledger_oid: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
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

// Refuse states that must be restored before any mutation, before reading the
// ledger rows: absent base, surviving trigger/function with both change tables
// missing, and split outbox/ledger presence.
fn before_versions(catalog: &Catalog, spec: &Spec) -> Result<Option<State>, sqlx::Error> {
    let kind = spec.kind;
    if catalog.identity_drift {
        return Err(protocol(format!(
            "{kind} feed relation identity changed under the held locks (a same-name replacement re-resolved to a different relation than the one locked); refuse startup"
        )));
    }
    if catalog.non_plain {
        return Err(protocol(format!(
            "{kind} feed relation is not a plain table (a view, materialized view, or foreign table is not an ordinary ledger); refuse startup"
        )));
    }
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

// Validate the ledger version column shape by catalog OID before trusting the
// rows, then classify the bounded version set. A NULL version row is retained
// for rejection rather than silently dropped by a decode failure.
fn installed_state(feed: Feed, spec: &Spec, catalog: &Catalog) -> Result<State, sqlx::Error> {
    let kind = spec.kind;
    let version_type = catalog.version_type.ok_or_else(|| {
        protocol(format!(
            "{kind} ledger {} has no version column; restore the versioned ledger schema to preserve issued cursors",
            spec.ledger
        ))
    })?;
    if version_type == VERSION_TYPE_TEXT {
        return Err(protocol(format!(
            "{kind} ledger version column is text; expected an integer version column"
        )));
    }
    if !matches!(
        version_type,
        VERSION_TYPE_SMALLINT | VERSION_TYPE_INTEGER | VERSION_TYPE_BIGINT
    ) {
        return Err(protocol(format!(
            "{kind} ledger version column has type OID {version_type}; expected the integer family (smallint/integer/bigint)"
        )));
    }
    let versions = &catalog.versions;
    if versions.iter().any(Option::is_none) {
        return Err(protocol(format!(
            "{kind} ledger contains NULL version rows; restore the versioned ledger schema to preserve issued cursors"
        )));
    }
    let versions: Vec<i64> = versions.iter().map(|v| v.unwrap_or(0)).collect();
    let body = catalog.function_body.as_deref();
    let matches = |sql| compiled_body(sql).is_some_and(|expected| body == Some(expected));
    match (feed, versions.as_slice()) {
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
            "{kind} ledger {versions:?} has an invalid capture trigger, function, or outbox shape"
        ))),
        _ => Err(protocol(format!(
            "{kind} ledger version set {versions:?} is not supported"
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
// diagnostics while retaining the underlying database cause and failing stage.
// 57014 is generic cancellation (statement_timeout or administrator terminate),
// not proof of either, so the message preserves the code rather than asserting
// a cause.
fn probe_error(error: sqlx::Error, spec: &Spec, stage: &str) -> sqlx::Error {
    let code = sql_code(&error);
    let kind = spec.kind;
    let message = match code.as_deref() {
        Some("55P03") => format!(
            "{kind} feed readiness {stage} is busy: a writer or restore holds a required relation lock; retry after it commits"
        ),
        Some("57014") => {
            format!("{kind} feed readiness {stage} was cancelled (SQLSTATE 57014); retry startup")
        }
        Some("42501") => format!("{kind} feed readiness {stage} is inaccessible: {error}"),
        Some("42P01") => {
            format!("{kind} feed readiness {stage} vanished during the check: {error}")
        }
        _ => return error,
    };
    protocol(message)
}

async fn classify(
    connection: &mut sqlx::PgConnection,
    spec: &Spec,
) -> Result<Catalog, sqlx::Error> {
    // Resolve presence first so an absent ledger skips its literal statement;
    // a 42P01 between resolve and classify is retried within the fixed cap.
    let mut catalog = run_core(connection, spec).await?;
    for attempt in 0..=LOCK_RETRIES {
        if catalog.ledger {
            match run_ledger(connection, spec).await {
                Ok(full) => {
                    catalog = full;
                    break;
                }
                Err(error)
                    if sql_code(&error).as_deref() == Some("42P01") && attempt < LOCK_RETRIES =>
                {
                    catalog = run_core(connection, spec).await?;
                    continue;
                }
                Err(error) => return Err(probe_error(error, spec, "ledger classification")),
            }
        } else {
            break;
        }
    }
    Ok(catalog)
}

async fn run_core(
    connection: &mut sqlx::PgConnection,
    spec: &Spec,
) -> Result<Catalog, sqlx::Error> {
    sqlx::query_as::<_, Catalog>(CATALOG_CORE)
        .bind(spec.base)
        .bind(spec.outbox)
        .bind(spec.ledger)
        .bind(spec.routine)
        .bind(spec.trigger)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "catalog check"))
}

async fn run_ledger(
    connection: &mut sqlx::PgConnection,
    spec: &Spec,
) -> Result<Catalog, sqlx::Error> {
    let ledger_sql = CATALOG_LEDGER.replace("{ledger}", spec.ledger);
    sqlx::query_as::<_, Catalog>(ledger_sql.as_str())
        .bind(spec.base)
        .bind(spec.outbox)
        .bind(spec.ledger)
        .bind(spec.routine)
        .bind(spec.trigger)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "ledger lock"))
}

// Classify from one consistent snapshot and derive the state. before_versions
// refuses malformed shapes before the ledger rows are trusted; installed_state
// validates the version-column shape by catalog OID and classifies the bounded
// version set.
async fn classify_state(
    connection: &mut sqlx::PgConnection,
    feed: Feed,
    spec: &Spec,
) -> Result<(State, Catalog), sqlx::Error> {
    // classify #1 uses run_core only (no ledger relation lock) so a restore
    // holding the outbox ACCESS EXCLUSIVE can rename the ledger out without
    // deadlocking against the installer's ledger ACCESS SHARE. classify #2
    // (after mutation locks) uses full classify with the ledger lock.
    let catalog = run_core(connection, spec).await?;
    let state = if let Some(state) = before_versions(&catalog, spec)? {
        state
    } else if catalog.version_type.is_none() {
        // run_core only: no version column info available; treat as Pristine
        // so the mutation phase runs the idempotent install script.
        State::Pristine
    } else {
        installed_state(feed, spec, &catalog)?
    };
    Ok((state, catalog))
}

// Resolve a relation OID to its current quoted identifier. Locking by the
// identifier resolved from the pre-lock OID pins the relation that was
// classified, even if a same-name swap renamed it in the meantime, so the
// post-lock classification re-resolving the original name trips the identity
// fence.
async fn lock_by_oid(
    connection: &mut sqlx::PgConnection,
    oid: i32,
    mode: &str,
) -> Result<(), sqlx::Error> {
    let relname: String =
        sqlx::query_scalar("SELECT quote_ident(relname) FROM pg_class WHERE oid = $1")
            .bind(oid)
            .fetch_one(&mut *connection)
            .await?;
    sqlx::query(&format!("LOCK TABLE {relname} IN {mode} MODE"))
        .execute(&mut *connection)
        .await?;
    Ok(())
}

// Lock the change tables for mutation by the relation OIDs resolved before the
// lock, not by name, so a same-name swap committed between classification and
// the lock pins the old relation and the post-lock classification re-resolving
// the name trips the identity fence. The base writer fence is already held.
// Returns the failing stage alongside the raw error.
async fn lock_change_tables(
    connection: &mut sqlx::PgConnection,
    catalog: &Catalog,
) -> Result<(), (String, sqlx::Error)> {
    if let Some(outbox_oid) = catalog.outbox_oid {
        lock_by_oid(connection, outbox_oid, "ACCESS SHARE")
            .await
            .map_err(|error| ("outbox lock".to_owned(), error))?;
    }
    if let Some(ledger_oid) = catalog.ledger_oid {
        lock_by_oid(connection, ledger_oid, "ACCESS EXCLUSIVE")
            .await
            .map_err(|error| ("ledger lock".to_owned(), error))?;
    }
    Ok(())
}

pub(super) async fn install(pool: &PgPool, feed: Feed) -> Result<(), sqlx::Error> {
    let spec = feed.spec();
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!("SET LOCAL lock_timeout = '{PROBE_LOCK_TIMEOUT}'"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!(
        "SET LOCAL statement_timeout = '{PROBE_STATEMENT_TIMEOUT}'"
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(spec.advisory_key)
        .execute(&mut *tx)
        .await
        .map_err(|error| probe_error(error, &spec, "feed advisory lock"))?;

    // Base reader-compatible fence: ACCESS SHARE blocks behind any restore
    // holding the base ACCESS EXCLUSIVE lock (so classification sees one
    // consistent post-restore state) without conflicting with ordinary readers
    // or row writers, preserving the landed healthy-startup privilege profile.
    // Bounded 42P01 retry re-resolves presence between resolve and lock.
    let base_share_sql = format!("LOCK TABLE {} IN ACCESS SHARE MODE", spec.base);
    for attempt in 0..=LOCK_RETRIES {
        sqlx::query("SAVEPOINT base_lock").execute(&mut *tx).await?;
        match sqlx::query(&base_share_sql).execute(&mut *tx).await {
            Ok(_) => {
                sqlx::query("RELEASE SAVEPOINT base_lock")
                    .execute(&mut *tx)
                    .await?;
                break;
            }
            Err(error)
                if sql_code(&error).as_deref() == Some("42P01") && attempt < LOCK_RETRIES =>
            {
                sqlx::query("ROLLBACK TO SAVEPOINT base_lock")
                    .execute(&mut *tx)
                    .await?;
                continue;
            }
            Err(error) => return Err(probe_error(error, &spec, "base relation lock")),
        }
    }

    let (state, mut catalog) = classify_state(&mut *tx, feed, &spec).await?;
    if state == State::Ready {
        // Healthy restart under the reader-compatible base fence: no change-table
        // mutation and no exclusive base lock, commit and return.
        return tx.commit().await;
    }

    // Mutation is needed. Escalate the base fence to ACCESS EXCLUSIVE and take
    // the change-table fences, each with a bounded 42P01 retry.
    for attempt in 0..=LOCK_RETRIES {
        sqlx::query("SAVEPOINT mutation_locks")
            .execute(&mut *tx)
            .await?;
        match sqlx::query(spec.lock_sql).execute(&mut *tx).await {
            Ok(_) => {
                sqlx::query("RELEASE SAVEPOINT mutation_locks")
                    .execute(&mut *tx)
                    .await?;
                break;
            }
            Err(error)
                if sql_code(&error).as_deref() == Some("42P01") && attempt < LOCK_RETRIES =>
            {
                sqlx::query("ROLLBACK TO SAVEPOINT mutation_locks")
                    .execute(&mut *tx)
                    .await?;
                let (_, refreshed) = classify_state(&mut *tx, feed, &spec).await?;
                catalog = refreshed;
                continue;
            }
            Err(error) => return Err(probe_error(error, &spec, "base relation lock")),
        }
    }
    for attempt in 0..=LOCK_RETRIES {
        sqlx::query("SAVEPOINT readiness_locks")
            .execute(&mut *tx)
            .await?;
        match lock_change_tables(&mut *tx, &catalog).await {
            Ok(()) => {
                sqlx::query("RELEASE SAVEPOINT readiness_locks")
                    .execute(&mut *tx)
                    .await?;
                break;
            }
            Err((_stage, error))
                if sql_code(&error).as_deref() == Some("42P01") && attempt < LOCK_RETRIES =>
            {
                sqlx::query("ROLLBACK TO SAVEPOINT readiness_locks")
                    .execute(&mut *tx)
                    .await?;
                let (_, refreshed) = classify_state(&mut *tx, feed, &spec).await?;
                catalog = refreshed;
                continue;
            }
            Err((stage, error)) => return Err(probe_error(error, &spec, &stage)),
        }
    }

    // Reclassify under the held locks with the OID identity fence; only a
    // non-Ready classification may mutate state.
    let catalog = classify(&mut *tx, &spec).await?;
    let state = if let Some(state) = before_versions(&catalog, &spec)? {
        state
    } else {
        installed_state(feed, &spec, &catalog)?
    };
    if state != State::Ready {
        // Separate explicit budget for the migration work, distinct from the
        // readiness bounds above.
        sqlx::query(&format!(
            "SET LOCAL statement_timeout = '{MIGRATION_STATEMENT_TIMEOUT}'"
        ))
        .execute(&mut *tx)
        .await?;
        match state {
            State::Legacy => {
                // Upgrade path can never seed: the version-1 marker already
                // exists, and this script has no seed backfill.
                let upgrade = spec.upgrade.ok_or_else(|| {
                    protocol(format!(
                        "{} legacy feed has no upgrade script; refuse startup",
                        spec.kind
                    ))
                })?;
                sqlx::raw_sql(upgrade)
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| probe_error(error, &spec, "migration"))?;
            }
            State::Pristine => {
                sqlx::raw_sql(spec.migration)
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| probe_error(error, &spec, "migration"))?;
            }
            State::Ready => {}
        }
    }
    tx.commit().await
}
