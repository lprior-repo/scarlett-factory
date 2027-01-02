use sqlx::{Connection, PgConnection, PgPool, Postgres, Transaction};

const PROBE_LOCK_TIMEOUT: &str = "5s";
const PROBE_STATEMENT_TIMEOUT: &str = "30s";
const MIGRATION_STATEMENT_TIMEOUT: &str = "300s";
const VERSION_TYPE_SMALLINT: i32 = 21;
const VERSION_TYPE_INTEGER: i32 = 23;
const VERSION_TYPE_BIGINT: i32 = 20;
const VERSION_TYPE_TEXT: i32 = 25;

const TRACE_V1: &str =
    include_str!("../../../../../migrations/factory-observability-trace-changes-v1.sql");
const TENANT_MIGRATION: &str =
    include_str!("../../../../../migrations/0460-observability-project-backfill.sql");

fn tenant_body(function: &str) -> Option<&'static str> {
    let signature = format!("CREATE OR REPLACE FUNCTION public.{function}()");
    let (prefix, _) = TENANT_MIGRATION.split_once(&signature)?;
    compiled_body(TENANT_MIGRATION.get(prefix.len()..)?)
}

#[derive(Clone, Copy)]
pub(super) enum Feed {
    Trace,
    Signal,
    Branch,
}

struct Spec {
    kind: &'static str,
    base: &'static str,
    outbox: &'static str,
    trigger: &'static str,
    routine: &'static str,
    ledger: &'static str,
    advisory_key: i64,
    migration: &'static str,
    upgrade: Option<String>,
}

impl Feed {
    fn spec(self) -> Spec {
        match self {
            Self::Trace => {
                let migration: &'static str =
                    include_str!("../../../../../migrations/factory-observability-trace-changes.sql");
                Spec {
                    kind: "trace",
                    base: "public.scarlett_ai_spans",
                    outbox: "public.scarlett_span_changes",
                    trigger: "scarlett_span_changes_root_audit",
                    routine: "public.scarlett_span_changes_audit()",
                    ledger: "public.scarlett_span_changes_schema",
                    advisory_key: 7_214_013_108,
                    migration,
                    upgrade: trace_upgrade(migration),
                }
            }
            Self::Signal => Spec {
                kind: "signal",
                base: "public.scarlett_observability_events",
                outbox: "public.scarlett_signal_changes",
                trigger: "scarlett_signal_changes_audit",
                routine: "public.scarlett_signal_changes_audit()",
                ledger: "public.scarlett_signal_changes_schema",
                advisory_key: 7_214_013_109,
                migration: include_str!(
                    "../../../../../migrations/factory-observability-signal-changes.sql"
                ),
                upgrade: None,
            },
            Self::Branch => Spec {
                kind: "branch",
                base: "public.scarlett_ai_spans",
                outbox: "public.scarlett_branch_changes",
                trigger: "scarlett_branch_changes_audit",
                routine: "public.scarlett_branch_changes_audit()",
                ledger: "public.scarlett_branch_changes_schema",
                advisory_key: 7_214_013_110,
                migration: include_str!("../../../../../migrations/0270-branch-changes.sql"),
                upgrade: None,
            },
        }
    }
}

const DISCOVER: &str = "
SELECT to_regclass($1)::oid::int AS base_oid,
       to_regclass($2)::oid::int AS outbox_oid,
       to_regclass($3)::oid::int AS ledger_oid";

const CATALOG: &str = "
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
                 AND a.atttypid = 'pg_catalog.bool'::regtype AND a.attnotnull) AS valid_removed,
       shape.version_type AS version_type,
       ARRAY[]::bigint[] AS versions,
       objects.base::oid::int AS base_oid,
       objects.outbox::oid::int AS outbox_oid,
       objects.ledger::oid::int AS ledger_oid,
       EXISTS (SELECT 1 FROM pg_class c
               WHERE c.oid IN (objects.base, objects.outbox, objects.ledger)
                 AND c.relkind <> 'r') AS non_plain
FROM objects
LEFT JOIN pg_trigger t ON t.tgrelid = objects.base AND t.tgname = $5
LEFT JOIN pg_proc p ON p.oid = objects.routine
LEFT JOIN pg_language lang ON lang.oid = p.prolang
LEFT JOIN shape ON true";

#[derive(Clone, Copy, PartialEq, Eq, Debug, sqlx::FromRow)]
struct Presence {
    base_oid: Option<i32>,
    outbox_oid: Option<i32>,
    ledger_oid: Option<i32>,
}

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
    non_plain: bool,
    base_oid: Option<i32>,
    outbox_oid: Option<i32>,
    ledger_oid: Option<i32>,
}

impl Catalog {
    fn presence(&self) -> Presence {
        Presence {
            base_oid: self.base_oid,
            outbox_oid: self.outbox_oid,
            ledger_oid: self.ledger_oid,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Pristine,
    OlderData,
    Ready,
}

fn compiled_body(sql: &str) -> Option<&str> {
    let (_, rest) = sql.split_once("AS $$")?;
    rest.split_once("$$").map(|(body, _)| body)
}

fn audit_function_block(migration: &str) -> Option<&str> {
    let signature = "CREATE OR REPLACE FUNCTION public.scarlett_span_changes_audit()";
    let (prefix, _) = migration.split_once(signature)?;
    let block = migration.get(prefix.len()..)?;
    let (body, _) = block.split_once("$$;")?;
    block.get(..body.len().checked_add("$$;".len())?)
}

fn trace_upgrade(migration: &str) -> Option<String> {
    let func = audit_function_block(migration)?;
    Some(format!(
        "ALTER TABLE public.scarlett_span_changes ADD COLUMN IF NOT EXISTS removed boolean NOT NULL DEFAULT false;
DROP INDEX IF EXISTS public.scarlett_span_changes_trace_xact_cursor_idx;
CREATE INDEX IF NOT EXISTS scarlett_span_changes_trace_cursor_idx
    ON public.scarlett_span_changes (trace_id, cursor_id DESC);
CREATE INDEX IF NOT EXISTS scarlett_span_changes_span_cursor_idx
    ON public.scarlett_span_changes (trace_id, span_id, cursor_id DESC);
{func}
DROP TRIGGER IF EXISTS scarlett_span_changes_root_audit ON public.scarlett_ai_spans;
CREATE TRIGGER scarlett_span_changes_root_audit
    AFTER INSERT OR UPDATE OR DELETE ON public.scarlett_ai_spans
    FOR EACH ROW EXECUTE FUNCTION public.scarlett_span_changes_audit();
INSERT INTO public.scarlett_span_changes_schema (version) VALUES (2)
ON CONFLICT (version) DO NOTHING;
"
    ))
}

fn protocol(message: String) -> sqlx::Error {
    sqlx::Error::Protocol(message)
}

fn identity_error(spec: &Spec) -> sqlx::Error {
    protocol(format!(
        "{} feed relation identity changed under the held locks (a same-name replacement re-resolved to a different relation than the one locked); refuse startup",
        spec.kind
    ))
}

fn before_versions(catalog: &Catalog, spec: &Spec) -> Result<Option<State>, sqlx::Error> {
    let kind = spec.kind;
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
    let tenant = tenant_body(match feed {
        Feed::Trace => "scarlett_span_changes_audit",
        Feed::Signal => "scarlett_signal_changes_audit",
        Feed::Branch => "scarlett_branch_changes_audit",
    });
    let tenant_matches = tenant.is_some_and(|expected| body == Some(expected));
    match (feed, versions.as_slice()) {
        (Feed::Trace, [1]) if catalog.valid_trigger && !catalog.removed && matches(TRACE_V1) => {
            Ok(State::OlderData)
        }
        (Feed::Trace, [1, 2])
            if catalog.valid_trigger
                && catalog.valid_removed
                && (matches(spec.migration) || tenant_matches) =>
        {
            Ok(State::Ready)
        }
        (Feed::Signal, [1]) | (Feed::Branch, [1])
            if catalog.valid_trigger && (matches(spec.migration) || tenant_matches) =>
        {
            Ok(State::Ready)
        }
        (Feed::Trace, [1] | [1, 2]) | (Feed::Signal, [1]) | (Feed::Branch, [1]) => {
            Err(protocol(format!(
                "{kind} ledger {versions:?} has an invalid capture trigger, function, or outbox shape"
            )))
        }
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

async fn discover(connection: &mut PgConnection, spec: &Spec) -> Result<Presence, sqlx::Error> {
    sqlx::query_as::<_, Presence>(DISCOVER)
        .bind(spec.base)
        .bind(spec.outbox)
        .bind(spec.ledger)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "catalog check"))
}

async fn qualified_name(
    connection: &mut PgConnection,
    oid: i32,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT quote_ident(n.nspname) || '.' || quote_ident(c.relname)
         FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE c.oid::bigint = $1",
    )
    .bind(i64::from(oid))
    .fetch_optional(&mut *connection)
    .await
}

async fn lock_relation(
    connection: &mut PgConnection,
    spec: &Spec,
    oid: i32,
    mode: &str,
    stage: &str,
) -> Result<(), sqlx::Error> {
    let qualified = qualified_name(&mut *connection, oid)
        .await
        .map_err(|error| probe_error(error, spec, stage))?
        .ok_or_else(|| {
            protocol(format!(
                "{} feed readiness {stage} vanished during the check; retry startup",
                spec.kind
            ))
        })?;
    sqlx::query(&format!("LOCK TABLE {qualified} IN {mode} MODE"))
        .execute(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, stage))?;
    Ok(())
}

async fn verify_lock(
    connection: &mut PgConnection,
    spec: &Spec,
    oid: i32,
    pg_mode: &str,
) -> Result<(), sqlx::Error> {
    let held: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM pg_locks
            WHERE pid = pg_backend_pid() AND locktype = 'relation' AND granted
              AND relation::bigint = $1 AND mode = $2
         )",
    )
    .bind(i64::from(oid))
    .bind(pg_mode)
    .fetch_one(&mut *connection)
    .await
    .map_err(|error| probe_error(error, spec, "relation lock verification"))?;
    if !held {
        return Err(protocol(format!(
            "{} feed required relation lock is not held after acquisition; refuse startup",
            spec.kind
        )));
    }
    Ok(())
}

async fn verify_plan_locks(
    connection: &mut PgConnection,
    spec: &Spec,
    plan: &Presence,
    base_mode: &str,
    outbox_mode: &str,
    ledger_mode: &str,
) -> Result<(), sqlx::Error> {
    if let Some(oid) = plan.base_oid {
        verify_lock(&mut *connection, spec, oid, base_mode).await?;
    }
    if let Some(oid) = plan.outbox_oid {
        verify_lock(&mut *connection, spec, oid, outbox_mode).await?;
    }
    if let Some(oid) = plan.ledger_oid {
        verify_lock(&mut *connection, spec, oid, ledger_mode).await?;
    }
    Ok(())
}

async fn ensure_identity(
    connection: &mut PgConnection,
    spec: &Spec,
    plan: Presence,
) -> Result<(), sqlx::Error> {
    let current = discover(&mut *connection, spec).await?;
    if current != plan {
        return Err(identity_error(spec));
    }
    Ok(())
}

async fn classify_locked(
    connection: &mut PgConnection,
    feed: Feed,
    spec: &Spec,
) -> Result<(State, Catalog), sqlx::Error> {
    let mut catalog = sqlx::query_as::<_, Catalog>(CATALOG)
        .bind(spec.base)
        .bind(spec.outbox)
        .bind(spec.ledger)
        .bind(spec.routine)
        .bind(spec.trigger)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "catalog check"))?;
    if catalog.removed
        && catalog.valid_removed
        && let Some(oid) = catalog.outbox_oid
    {
        let default_is_false: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                    SELECT 1 FROM pg_attrdef d
                    JOIN pg_attribute a ON a.attrelid = d.adrelid AND a.attnum = d.adnum
                    WHERE d.adrelid::bigint = $1 AND a.attname = 'removed' AND NOT a.attisdropped
                      AND pg_get_expr(d.adbin, d.adrelid) = 'false'
                 )",
        )
        .bind(i64::from(oid))
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "catalog check"))?;
        catalog.valid_removed = default_is_false;
    }
    let state = if let Some(state) = before_versions(&catalog, spec)? {
        state
    } else {
        if catalog.ledger
            && matches!(
                catalog.version_type,
                Some(VERSION_TYPE_SMALLINT | VERSION_TYPE_INTEGER | VERSION_TYPE_BIGINT)
            )
        {
            let versions_sql = format!(
                "SELECT l.version::bigint FROM {} l ORDER BY l.version NULLS LAST LIMIT 3",
                spec.ledger
            );
            catalog.versions = sqlx::query_scalar::<_, Option<i64>>(&versions_sql)
                .fetch_all(&mut *connection)
                .await
                .map_err(|error| probe_error(error, spec, "ledger lock"))?;
        }
        installed_state(feed, spec, &catalog)?
    };
    Ok((state, catalog))
}

async fn read_probe(
    connection: &mut PgConnection,
    feed: Feed,
    spec: &Spec,
) -> Result<(State, Catalog), sqlx::Error> {
    let base_present: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(spec.base)
        .fetch_one(&mut *connection)
        .await
        .map_err(|error| probe_error(error, spec, "catalog check"))?;
    if !base_present {
        return Err(protocol(format!(
            "{} absent; {} feed install fails closed",
            spec.base, spec.kind
        )));
    }
    sqlx::query("SAVEPOINT readiness_probe")
        .execute(&mut *connection)
        .await?;
    let result = async {
        sqlx::query(&format!("LOCK TABLE {} IN ACCESS SHARE MODE", spec.base))
            .execute(&mut *connection)
            .await
            .map_err(|error| probe_error(error, spec, "base relation lock"))?;
        let presence = discover(&mut *connection, spec).await?;
        ensure_identity(&mut *connection, spec, presence).await?;
        if let Some(oid) = presence.outbox_oid {
            lock_relation(&mut *connection, spec, oid, "ACCESS SHARE", "outbox lock").await?;
        }
        if let Some(oid) = presence.ledger_oid {
            lock_relation(&mut *connection, spec, oid, "ACCESS SHARE", "ledger lock").await?;
        }
        ensure_identity(&mut *connection, spec, presence).await?;
        let (state, catalog) = classify_locked(&mut *connection, feed, spec).await?;
        if catalog.presence() != presence {
            return Err(identity_error(spec));
        }
        verify_plan_locks(
            &mut *connection,
            spec,
            &presence,
            "AccessShareLock",
            "AccessShareLock",
            "AccessShareLock",
        )
        .await?;
        Ok((state, catalog))
    }
    .await;
    let rolled_back = sqlx::query("ROLLBACK TO SAVEPOINT readiness_probe")
        .execute(&mut *connection)
        .await;
    match (result, rolled_back) {
        (Ok(value), Ok(_)) => {
            sqlx::query("RELEASE SAVEPOINT readiness_probe")
                .execute(&mut *connection)
                .await?;
            Ok(value)
        }
        (Ok(_), Err(error)) => Err(error),
        (Err(error), _) => Err(error),
    }
}

async fn install_tx(
    tx: &mut Transaction<'_, Postgres>,
    feed: Feed,
    spec: &Spec,
) -> Result<(), sqlx::Error> {
    sqlx::query("SET TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .execute(&mut **tx)
        .await?;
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

    let (initial_state, initial_catalog) = read_probe(tx, feed, spec).await?;
    if initial_state == State::Ready {
        return Ok(());
    }

    let plan = initial_catalog.presence();
    let base_oid = plan.base_oid.ok_or_else(|| {
        protocol(format!(
            "{} absent; {} feed install fails closed",
            spec.base, spec.kind
        ))
    })?;
    lock_relation(tx, spec, base_oid, "ACCESS EXCLUSIVE", "base relation lock").await?;
    let outbox_mode = if initial_state == State::OlderData {
        "ACCESS EXCLUSIVE"
    } else {
        "ACCESS SHARE"
    };
    ensure_identity(tx, spec, plan).await?;
    if let Some(oid) = plan.outbox_oid {
        lock_relation(tx, spec, oid, outbox_mode, "outbox lock").await?;
    }
    if let Some(oid) = plan.ledger_oid {
        lock_relation(tx, spec, oid, "ACCESS EXCLUSIVE", "ledger lock").await?;
    }

    ensure_identity(tx, spec, plan).await?;
    let (state, catalog) = classify_locked(tx, feed, spec).await?;
    if catalog.presence() != plan {
        return Err(identity_error(spec));
    }
    let outbox_pg_mode = if initial_state == State::OlderData {
        "AccessExclusiveLock"
    } else {
        "AccessShareLock"
    };
    verify_plan_locks(
        tx,
        spec,
        &plan,
        "AccessExclusiveLock",
        outbox_pg_mode,
        "AccessExclusiveLock",
    )
    .await?;

    if state == State::Ready {
        return Ok(());
    }
    sqlx::query(&format!(
        "SET LOCAL statement_timeout = '{MIGRATION_STATEMENT_TIMEOUT}'"
    ))
    .execute(&mut **tx)
    .await?;
    match state {
        State::OlderData => {
            let upgrade = spec.upgrade.as_ref().ok_or_else(|| {
                protocol(format!(
                    "{} legacy feed has no upgrade script; refuse startup",
                    spec.kind
                ))
            })?;
            sqlx::raw_sql(upgrade)
                .execute(&mut **tx)
                .await
                .map_err(|error| probe_error(error, spec, "migration"))?;
        }
        State::Pristine => {
            sqlx::raw_sql(spec.migration)
                .execute(&mut **tx)
                .await
                .map_err(|error| probe_error(error, spec, "migration"))?;
        }
        State::Ready => {}
    }
    Ok(())
}

async fn already_ready(pool: &PgPool, feed: Feed, spec: &Spec) -> Result<bool, sqlx::Error> {
    let mut connection = pool.acquire().await?;
    let mut tx = connection
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await?;
    sqlx::query(&format!("SET LOCAL lock_timeout = '{PROBE_LOCK_TIMEOUT}'"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&format!(
        "SET LOCAL statement_timeout = '{PROBE_STATEMENT_TIMEOUT}'"
    ))
    .execute(&mut *tx)
    .await?;
    let result = classify_locked(&mut tx, feed, spec).await;
    let rollback = tx.rollback().await;
    let (state, _) = result?;
    rollback?;
    Ok(state == State::Ready)
}

pub(super) async fn install(pool: &PgPool, feed: Feed) -> Result<(), sqlx::Error> {
    let spec = feed.spec();
    if already_ready(pool, feed, &spec).await? {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    let result = install_tx(&mut tx, feed, &spec).await;
    match result {
        Ok(()) => tx.commit().await,
        Err(error) => {
            let _ = tx.rollback().await;
            Err(error)
        }
    }
}
