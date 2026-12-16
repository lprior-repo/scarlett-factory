//! Refuse partial restores rather than reseeding an already published cursor stream.
use sqlx::{Acquire, PgPool, Postgres, Transaction};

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
                versions_sql: "SELECT version FROM public.scarlett_span_changes_schema ORDER BY version LIMIT 3",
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
                versions_sql: "SELECT version FROM public.scarlett_signal_changes_schema ORDER BY version LIMIT 3",
                lock_sql: "LOCK TABLE public.scarlett_observability_events IN ACCESS EXCLUSIVE MODE",
                advisory_key: 7_214_013_109,
                migration: include_str!("factory-observability-signal-changes.sql"),
            },
        }
    }
}

// Read the catalogs without waiting on writers of the base table. Match the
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
    versions: &[i32],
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

async fn probe(
    connection: &mut sqlx::PgConnection,
    feed: Feed,
    spec: &Spec,
) -> Result<State, sqlx::Error> {
    let catalog = sqlx::query_as::<_, Catalog>(CATALOG)
        .bind(spec.base)
        .bind(spec.outbox)
        .bind(spec.ledger)
        .bind(spec.routine)
        .bind(spec.trigger)
        .fetch_one(&mut *connection)
        .await?;
    if let Some(state) = before_versions(&catalog, spec)? {
        return Ok(state);
    }
    let versions = sqlx::query_scalar::<_, i32>(spec.versions_sql)
        .fetch_all(connection)
        .await?;
    installed_state(feed, spec, &catalog, &versions)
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
    // This probe sees the previous installer's commit. Release any ledger lock
    // from the probe before taking the base writer lock (base before ledger).
    let mut soft_probe = tx.begin().await?;
    let state = probe(&mut soft_probe, feed, spec).await;
    soft_probe.rollback().await?;
    if state? == State::Ready {
        return Ok(());
    }
    sqlx::query(spec.lock_sql).execute(&mut **tx).await?;
    // A restore can have committed while we waited for the base lock.
    if probe(tx, feed, spec).await? != State::Ready {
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
