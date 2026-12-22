use std::time::Duration;

use sqlx::{Connection, PgConnection, PgPool};

use super::guards::{
    FUNCTIONS, GRANT_TABLE, GRANT_TRIGGERS, GRANTS, PREFIX, THREAD_TRIGGERS, Trigger,
};
use super::{PROTECTED_ID_PREFIX, ProtectedIncarnationError as Error, sql};
use crate::pg::agent_turn_admission::GuardedCheckout;

const INSTALL_ADVISORY_KEY: &str = "scarlett_protected_incarnations_schema";
const THREADS: &str = "scarlett_threads";
const LOCK_TIMEOUT: &str = "SET LOCAL lock_timeout = '5s'";
const STATEMENT_TIMEOUT: &str = "SET LOCAL statement_timeout = '20s'";
const TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_VECTOR_TABLES: usize = 128;
const VECTOR_DISCOVERY_LIMIT: i64 = MAX_VECTOR_TABLES as i64 + 1;
const BASE_CHILDREN: [(&str, &str); 3] = [
    ("scarlett_agent_turn_admissions", "thread_id"),
    ("scarlett_messages", "thread_id"),
    ("scarlett_thread_state", "threadId"),
];

pub async fn ensure_protected_incarnation_schema(pool: &PgPool) -> Result<(), Error> {
    run(pool, true).await
}

pub async fn check_protected_incarnation_schema(pool: &PgPool) -> Result<(), Error> {
    run(pool, false).await
}

async fn run(pool: &PgPool, install: bool) -> Result<(), Error> {
    tokio::time::timeout(TOTAL_TIMEOUT, reconcile(pool, install))
        .await
        .map_err(|_| Error::SchemaTimeout)?
}

async fn reconcile(pool: &PgPool, install: bool) -> Result<(), Error> {
    let mut checkout = GuardedCheckout::new(pool.acquire().await.map_err(sql("acquire"))?);
    let connection: &mut PgConnection = &mut checkout.conn;
    let mut tx = connection
        .begin_with("BEGIN ISOLATION LEVEL READ COMMITTED")
        .await
        .map_err(sql("begin"))?;
    setup(&mut tx).await?;
    if !relation_exists(&mut tx, THREADS).await? {
        return Err(Error::IncompatibleSchema("parent table"));
    }
    lock(&mut tx, THREADS, install, false).await?;
    verify_parent_table(&mut tx).await?;
    let grant_exists = relation_exists(&mut tx, GRANTS).await?;
    let create = install && !grant_exists;
    if !create && !grant_exists {
        return Err(Error::IncompatibleSchema("grant table"));
    }
    if grant_exists {
        lock(&mut tx, GRANTS, install, true).await?;
    }
    verify_supported_namespace(&mut tx).await?;
    let vectors = vector_tables(&mut tx).await?;
    let children = lock_children(&mut tx, &vectors, install).await?;
    verify_admission_trigger(&mut tx).await?;
    if create {
        install_guards(&mut tx, &children).await?;
    }
    verify_guards(&mut tx, &children).await?;
    verify_supported_namespace(&mut tx).await?;
    if vectors != vector_tables(&mut tx).await? {
        return Err(Error::IncompatibleSchema(
            "vector layout changed during validation",
        ));
    }
    if create {
        apply_durability_floor(&mut tx).await?;
    }
    tx.commit().await.map_err(Error::SchemaCommitUnconfirmed)?;
    checkout.finalize();
    Ok(())
}

async fn apply_durability_floor(conn: &mut PgConnection) -> Result<(), Error> {
    sqlx::query(
        "SELECT set_config('synchronous_commit', CASE current_setting('synchronous_commit') \
         WHEN 'off' THEN 'remote_write' WHEN 'local' THEN 'remote_write' \
         ELSE current_setting('synchronous_commit') END, true)",
    )
    .execute(conn)
    .await
    .map_err(sql("schema_durability"))?;
    Ok(())
}

async fn setup(conn: &mut PgConnection) -> Result<(), Error> {
    sqlx::query("SET LOCAL search_path = pg_catalog, pg_temp")
        .execute(&mut *conn)
        .await
        .map_err(sql("search_path"))?;
    let supported: bool = sqlx::query_scalar(
        "SELECT NOT pg_is_in_recovery() AND current_setting('transaction_read_only') = 'off' \
         AND current_setting('server_encoding') = 'UTF8' \
         AND current_setting('server_version_num')::integer >= 130000",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(sql("primary_probe"))?;
    if !supported {
        return Err(Error::UnsupportedDatabase);
    }
    let origin: bool = sqlx::query_scalar(
        "SELECT current_setting('session_replication_role') IN ('origin', 'local')",
    )
    .fetch_one(&mut *conn)
    .await
    .map_err(sql("replication_role"))?;
    if !origin {
        return Err(Error::IncompatibleSchema("replication role"));
    }
    for (statement, operation) in [
        (LOCK_TIMEOUT, "lock_timeout"),
        (STATEMENT_TIMEOUT, "statement_timeout"),
    ] {
        sqlx::query(statement)
            .execute(&mut *conn)
            .await
            .map_err(sql(operation))?;
    }
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(INSTALL_ADVISORY_KEY)
        .execute(&mut *conn)
        .await
        .map_err(sql("advisory_lock"))?;
    Ok(())
}

fn relation(table: &str) -> String {
    format!("public.\"{}\"", table.replace('"', "\"\""))
}

async fn lock(
    conn: &mut PgConnection,
    table: &str,
    exclusive: bool,
    nowait: bool,
) -> Result<(), Error> {
    let mode = if exclusive {
        "ACCESS EXCLUSIVE"
    } else {
        "EXCLUSIVE"
    };
    let suffix = if nowait { " NOWAIT" } else { "" };
    let statement = format!("LOCK TABLE ONLY {} IN {mode} MODE{suffix}", relation(table));
    sqlx::query(&statement)
        .execute(conn)
        .await
        .map_err(|source| {
            match source
                .as_database_error()
                .and_then(|error| error.code())
                .as_deref()
            {
                Some("55P03") => Error::SchemaBusy("relation lock"),
                _ => sql("lock_relation")(source),
            }
        })?;
    Ok(())
}

async fn relation_exists(conn: &mut PgConnection, table: &str) -> Result<bool, Error> {
    sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(relation(table))
        .fetch_one(conn)
        .await
        .map_err(sql("resolve_relation"))
}

struct Child<'a> {
    name: &'a str,
    scope: &'static str,
}

async fn verify_supported_namespace(conn: &mut PgConnection) -> Result<(), Error> {
    let other_layout: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname <> 'public' AND c.relpersistence <> 't' AND c.relkind IN ('r','p','f','v','m') \
           AND (c.relname IN ('scarlett_threads', 'scarlett_agent_turn_admissions', 'scarlett_messages', \
                              'scarlett_thread_state', 'scarlett_protected_incarnations') \
                OR starts_with(c.relname::text, 'memory_messages') \
                OR starts_with(c.relname::text, 'memory_observations')))",
    )
    .fetch_one(conn)
    .await
    .map_err(sql("verify_public_layout"))?;
    if other_layout {
        return Err(Error::IncompatibleSchema("non-public protected storage"));
    }
    Ok(())
}

async fn vector_tables(conn: &mut PgConnection) -> Result<Vec<String>, Error> {
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT c.relname::text FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
         WHERE n.nspname = 'public' AND c.relkind IN ('r','p','f','v','m') AND (\
             starts_with(c.relname::text, 'memory_messages') OR \
             starts_with(c.relname::text, 'memory_observations')) \
         ORDER BY c.relname::text COLLATE pg_catalog.\"C\" LIMIT $1",
    )
    .bind(VECTOR_DISCOVERY_LIMIT)
    .fetch_all(&mut *conn)
    .await
    .map_err(sql("discover_vector_tables"))?;
    if names.len() > MAX_VECTOR_TABLES {
        return Err(Error::IncompatibleSchema("too many vector tables"));
    }
    Ok(names)
}

async fn lock_children<'a>(
    conn: &mut PgConnection,
    vectors: &'a [String],
    exclusive: bool,
) -> Result<Vec<Child<'a>>, Error> {
    let children: Vec<_> = BASE_CHILDREN
        .into_iter()
        .map(|(name, scope)| Child { name, scope })
        .chain(vectors.iter().map(|name| Child {
            name,
            scope: "metadata",
        }))
        .collect();
    for child in &children {
        if !relation_exists(conn, child.name).await? {
            return Err(Error::IncompatibleSchema("child table"));
        }
        lock(conn, child.name, exclusive, true).await?;
        verify_child_table(conn, child).await?;
    }
    Ok(children)
}

const REQUIRED_TABLE_SHAPE: &str = "SELECT c.relkind = 'r' AND c.relpersistence = 'p' \
    AND NOT c.relrowsecurity AND NOT c.relhasrules AND NOT EXISTS (\
        SELECT 1 FROM pg_inherits i WHERE c.oid IN (i.inhrelid, i.inhparent)) \
    AND NOT EXISTS (SELECT 1 FROM unnest($2::text[], $3::text[]) AS e(name, ty) \
        WHERE NOT EXISTS (SELECT 1 FROM pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 \
        AND NOT a.attisdropped AND a.attgenerated = '' AND a.attidentity = '' \
        AND a.attname = e.name AND a.atttypid = e.ty::regtype)) \
    FROM pg_class c WHERE c.oid = to_regclass($1)";

async fn shape(
    conn: &mut PgConnection,
    table: &str,
    names: &[&str],
    types: &[&str],
) -> Result<bool, Error> {
    let result = sqlx::query_scalar(REQUIRED_TABLE_SHAPE)
        .bind(relation(table))
        .bind(names)
        .bind(types)
        .fetch_optional(conn)
        .await
        .map_err(sql("verify_relation_shape"))?;
    Ok(result == Some(true))
}

async fn verify_parent_table(conn: &mut PgConnection) -> Result<(), Error> {
    if !shape(
        conn,
        THREADS,
        &[
            "id",
            "resourceId",
            "title",
            "metadata",
            "createdAt",
            "createdAtZ",
            "updatedAt",
            "updatedAtZ",
        ],
        &[
            "text",
            "text",
            "text",
            "jsonb",
            "timestamp",
            "timestamptz",
            "timestamp",
            "timestamptz",
        ],
    )
    .await?
    {
        return Err(Error::IncompatibleSchema("parent table"));
    }
    let compatible: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_constraint c JOIN pg_attribute a ON a.attrelid = c.conrelid \
         JOIN pg_collation col ON col.oid = a.attcollation \
         WHERE c.conrelid = 'public.scarlett_threads'::regclass AND c.contype = 'p' \
         AND c.conkey = ARRAY[a.attnum] AND NOT c.condeferrable AND a.attname = 'id' \
         AND col.collisdeterministic AND col.oid = 'pg_catalog.\"default\"'::regcollation)",
    )
    .fetch_one(conn).await.map_err(sql("verify_parent_key"))?;
    if !compatible {
        return Err(Error::IncompatibleSchema("parent key"));
    }
    Ok(())
}

async fn verify_child_table(conn: &mut PgConnection, child: &Child<'_>) -> Result<(), Error> {
    let ty = if child.scope == "metadata" {
        "jsonb"
    } else {
        "text"
    };
    if !shape(conn, child.name, &[child.scope], &[ty]).await? {
        return Err(Error::IncompatibleSchema("child scope column"));
    }
    Ok(())
}

async fn verify_admission_trigger(conn: &mut PgConnection) -> Result<(), Error> {
    let attached: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM pg_trigger t JOIN pg_attribute a ON a.attrelid = t.tgrelid \
         WHERE t.tgrelid = 'public.scarlett_threads'::regclass AND a.attname = 'resourceId' \
           AND t.tgname = 'scarlett_agent_turn_admissions_thread_guard' \
           AND t.tgfoid = to_regprocedure('public.scarlett_admissions_guard_thread_mutation()') \
           AND t.tgtype = 27 AND t.tgattr::text = a.attnum::text AND t.tgqual IS NULL \
           AND NOT t.tgisinternal AND t.tgenabled IN ('O', 'A'))",
    )
    .fetch_one(conn)
    .await
    .map_err(sql("verify_admission_trigger"))?;
    if !attached {
        return Err(Error::IncompatibleSchema("admission lifecycle trigger"));
    }
    Ok(())
}

async fn install_guards(conn: &mut PgConnection, children: &[Child<'_>]) -> Result<(), Error> {
    for function in FUNCTIONS {
        sqlx::query(&function.ddl())
            .execute(&mut *conn)
            .await
            .map_err(sql("install_function"))?;
    }
    let grant_table = GRANT_TABLE.replace("__PREFIX__", PROTECTED_ID_PREFIX);
    sqlx::query(&grant_table)
        .execute(&mut *conn)
        .await
        .map_err(sql("create_grant_table"))?;
    install_triggers(conn, THREADS, &THREAD_TRIGGERS).await?;
    install_triggers(conn, GRANTS, &GRANT_TRIGGERS).await?;
    for child in children {
        install_triggers(conn, child.name, &Trigger::child(child.scope)).await?;
    }
    Ok(())
}

async fn install_triggers(
    conn: &mut PgConnection,
    table: &str,
    triggers: &[Trigger],
) -> Result<(), Error> {
    for trigger in triggers {
        sqlx::query(&trigger.ddl(&relation(table)))
            .execute(&mut *conn)
            .await
            .map_err(sql("install_trigger"))?;
        let statement = format!(
            "ALTER TABLE {} ENABLE ALWAYS TRIGGER {}",
            relation(table),
            trigger.name
        );
        sqlx::query(&statement)
            .execute(&mut *conn)
            .await
            .map_err(sql("enable_trigger"))?;
    }
    Ok(())
}

async fn verify_guards(conn: &mut PgConnection, children: &[Child<'_>]) -> Result<(), Error> {
    verify_functions(conn).await?;
    verify_grant_table(conn).await?;
    verify_triggers(conn, THREADS, &THREAD_TRIGGERS).await?;
    verify_triggers(conn, GRANTS, &GRANT_TRIGGERS).await?;
    reject_dirty(conn, THREADS, "id", "parent rows").await?;
    let any_grant: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM public.scarlett_protected_incarnations)")
            .fetch_one(&mut *conn)
            .await
            .map_err(sql("verify_no_grants"))?;
    if any_grant {
        return Err(Error::DirtyReservedData("grant rows"));
    }
    for child in children {
        verify_triggers(conn, child.name, &Trigger::child(child.scope)).await?;
        let expression = match child.scope {
            "metadata" => "(metadata->>'thread_id')",
            "threadId" => "\"threadId\"",
            _ => "thread_id",
        };
        reject_dirty(conn, child.name, expression, "child rows").await?;
    }
    Ok(())
}

async fn reject_dirty(
    conn: &mut PgConnection,
    table: &str,
    expression: &str,
    kind: &'static str,
) -> Result<(), Error> {
    let statement = format!(
        "SELECT EXISTS (SELECT 1 FROM {} WHERE starts_with({expression} COLLATE pg_catalog.\"C\", $1))",
        relation(table)
    );
    let found: bool = sqlx::query_scalar(&statement)
        .bind(PROTECTED_ID_PREFIX)
        .fetch_one(conn)
        .await
        .map_err(sql("scan_reserved_data"))?;
    if found {
        return Err(Error::DirtyReservedData(kind));
    }
    Ok(())
}

async fn verify_functions(conn: &mut PgConnection) -> Result<(), Error> {
    for function in FUNCTIONS {
        let signature = format!("public.{}({})", function.name, function.args);
        let scalar = !function.args.is_empty();
        let compatible: Option<bool> = sqlx::query_scalar(
            "SELECT NOT p.prosecdef AND p.prokind = 'f' AND p.prosrc = $2 \
             AND p.proconfig = ARRAY['search_path=pg_catalog, pg_temp'] AND p.proisstrict = $3 \
             AND NOT p.proretset AND NOT p.proleakproof AND p.pronargdefaults = 0 \
             AND p.provolatile = CASE WHEN $3 THEN 'i'::\"char\" ELSE 'v'::\"char\" END \
             AND p.prorettype = CASE WHEN $3 THEN 'boolean'::regtype ELSE 'trigger'::regtype END \
             AND l.lanname = CASE WHEN $3 THEN 'sql' ELSE 'plpgsql' END \
             FROM pg_proc p JOIN pg_language l ON l.oid = p.prolang WHERE p.oid = to_regprocedure($1)",
        )
        .bind(signature).bind(function.body()).bind(scalar)
        .fetch_optional(&mut *conn).await.map_err(sql("verify_function"))?;
        if compatible != Some(true) {
            return Err(Error::IncompatibleSchema("guard function"));
        }
    }
    Ok(())
}

async fn verify_grant_table(conn: &mut PgConnection) -> Result<(), Error> {
    if !shape(
        conn,
        GRANTS,
        &[
            "thread_id",
            "resource_id",
            "org_id",
            "user_id",
            "profile_revision",
            "created_at",
        ],
        &["text", "text", "text", "text", "bigint", "bigint"],
    )
    .await?
    {
        return Err(Error::IncompatibleSchema("grant columns"));
    }
    let compatible: bool = sqlx::query_scalar(include_str!("schema_grant_check.sql"))
        .bind(PROTECTED_ID_PREFIX)
        .fetch_one(conn)
        .await
        .map_err(sql("verify_grant_constraints"))?;
    if !compatible {
        return Err(Error::IncompatibleSchema("grant constraints"));
    }
    Ok(())
}

async fn verify_triggers(
    conn: &mut PgConnection,
    table: &str,
    triggers: &[Trigger],
) -> Result<(), Error> {
    let relation = relation(table);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_trigger WHERE tgrelid = to_regclass($1) AND NOT tgisinternal \
         AND (starts_with(tgname::text, $2) OR (tgtype::int & 2 <> 0 \
           AND NOT ($3 AND tgname = 'scarlett_agent_turn_admissions_thread_guard' \
                    AND tgfoid = to_regprocedure('public.scarlett_admissions_guard_thread_mutation()'))))",
    )
    .bind(&relation)
    .bind(PREFIX)
    .bind(table == THREADS)
    .fetch_one(&mut *conn)
    .await
    .map_err(sql("verify_trigger_count"))?;
    if usize::try_from(count).ok() != Some(triggers.len()) {
        return Err(Error::IncompatibleSchema("trigger count"));
    }
    for trigger in triggers {
        let signature = format!("public.{}()", trigger.function);
        let argument = trigger
            .arg
            .map_or_else(Vec::new, |arg| [arg.as_bytes(), &[0]].concat());
        let compatible: Option<bool> = sqlx::query_scalar(
            "SELECT NOT tgisinternal AND tgenabled = 'A' AND tgtype = $3 AND tgfoid = to_regprocedure($4) \
             AND tgargs = $5 AND tgqual IS NULL AND tgconstraint = 0 AND tgattr = ''::int2vector \
             FROM pg_trigger WHERE tgrelid = to_regclass($1) AND tgname = $2",
        )
        .bind(&relation).bind(trigger.name).bind(trigger.event.catalog_mask()).bind(signature).bind(argument)
        .fetch_optional(&mut *conn).await.map_err(sql("verify_trigger"))?;
        if compatible != Some(true) {
            return Err(Error::IncompatibleSchema("guard trigger"));
        }
    }
    Ok(())
}
