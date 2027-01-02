use std::time::{Duration, Instant};

use serde_json::json;
use sqlx::PgPool;
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::compile::{Refusal, compile};
use super::execute::{Limits, run};
use super::runs::StoredRuns;
use super::test_db::{MIGRATION, connect, create, database, migrated, options, scope, store};
use super::{RunApiError, InsightsStore, Page, QueryResult, SaveQueryInput, Scope};

const HOSTILE_OBJECTS: &str = "
CREATE TABLE public.fb15_no_rls(secret text);
INSERT INTO public.fb15_no_rls VALUES ('TOP-SECRET-NO-RLS');
GRANT SELECT ON public.fb15_no_rls TO scarlett_insights_reader;
CREATE TABLE public.fb15_fake_policy(secret text, org text, project text);
ALTER TABLE public.fb15_fake_policy ENABLE ROW LEVEL SECURITY;
ALTER TABLE public.fb15_fake_policy FORCE ROW LEVEL SECURITY;
CREATE POLICY fb15_fake ON public.fb15_fake_policy USING (current_setting('scarlett.project_id', true) <> '');
INSERT INTO public.fb15_fake_policy VALUES ('A-FAKE', 'org-1', 'a'), ('B-FAKE-SECRET', 'org-2', 'b');
GRANT SELECT ON public.fb15_fake_policy TO scarlett_insights_reader;
CREATE VIEW public.fb15_view AS SELECT * FROM public.scarlett_api_saved_queries;
GRANT SELECT ON public.fb15_view TO scarlett_insights_reader;
CREATE FUNCTION public.fb15_secret() RETURNS text LANGUAGE sql SECURITY DEFINER
    AS 'SELECT secret FROM public.fb15_no_rls LIMIT 1';
CREATE FUNCTION public.fb15_cross_project() RETURNS text LANGUAGE sql SECURITY DEFINER
    AS 'SELECT string_agg(name, '','') FROM public.scarlett_api_saved_queries';
CREATE FUNCTION public.fb15_sleep() RETURNS void LANGUAGE sql SECURITY DEFINER
    AS 'SELECT pg_sleep(5)';
GRANT EXECUTE ON ALL FUNCTIONS IN SCHEMA public TO PUBLIC;
";

const UNSAFE_CALLS: &[&str] = &[
    "pg_catalog.query_to_xml('SELECT secret FROM public.fb15_no_rls', false, false, '')",
    "query_to_xml('SELECT * FROM pg_settings', false, false, '')",
    "database_to_xml(true, false, '')",
    "public.fb15_secret()",
    "fb15_secret()",
    "public.fb15_cross_project()",
    "public.fb15_sleep()",
    "pg_sleep(5)",
    "repeat('X', 100000000)",
    "pg_advisory_lock(424242)",
    "pg_try_advisory_lock(424243)",
    "pg_advisory_xact_lock(424244)",
    "set_config('scarlett.project_id', 'b', true)",
    "current_setting('scarlett.project_id')",
    "pg_read_file('/etc/passwd')",
    "lo_import('/etc/passwd')",
    "pg_terminate_backend(1)",
    "nextval('x')",
];

const UNSAFE_RELATIONS: &[&str] = &[
    "public.fb15_no_rls",
    "fb15_fake_policy",
    "fb15_view",
    "pg_stat_activity",
    "pg_settings",
    "pg_catalog.pg_roles",
    "information_schema.tables",
    "public.projects",
    "flow.run",
    "public.scarlett_api_runs",
];

const UNSAFE_STATEMENTS: &[&str] = &[
    "SELECT 1; SELECT 2",
    "DELETE FROM scarlett_api_saved_queries",
    "WITH w AS (DELETE FROM scarlett_api_saved_queries RETURNING 1) SELECT 1",
    "SET ROLE scarlett_insights_reader; SELECT 1",
    "RESET ROLE",
    "COPY (SELECT 1) TO STDOUT",
    "SELECT * INTO copied FROM scarlett_api_saved_queries",
    "SELECT id FROM scarlett_api_saved_queries FOR UPDATE",
    "EXPLAIN SELECT 1",
    "VALUES (1)",
    "TABLE scarlett_api_saved_queries",
    "DO $$ BEGIN END $$",
    "",
];

fn positions(call: &str) -> [String; 10] {
    const SAVED: &str = "scarlett_api_saved_queries";
    [
        format!("SELECT {call}"),
        format!("SELECT id FROM {SAVED} WHERE ({call})::text IS NOT NULL"),
        format!("SELECT id FROM {SAVED} ORDER BY {call}"),
        format!("SELECT CAST({call} AS text)"),
        format!("SELECT (SELECT {call})"),
        format!("WITH w AS (SELECT {call} AS v) SELECT v FROM w"),
        format!("SELECT * FROM {call}"),
        format!("SELECT count(*) FROM {SAVED} GROUP BY {call}"),
        format!("SELECT count(*) FROM {SAVED} HAVING ({call})::text <> ''"),
        format!("SELECT a.id FROM {SAVED} a JOIN {SAVED} b ON ({call})::text = b.id"),
    ]
}

async fn save(pool: &PgPool, project: &Scope, name: &str) {
    let input = SaveQueryInput {
        name: name.into(),
        sql: "SELECT 1".into(),
    };
    store(pool).save_query(project, input).await.unwrap();
}

async fn read(pool: &PgPool, project: &Scope, sql: &str) -> QueryResult {
    store(pool)
        .execute(project, sql)
        .await
        .unwrap_or_else(|error| panic!("{sql}: {error}"))
}

async fn refusal(pool: &PgPool, sql: &str) -> RunApiError {
    match store(pool).execute(&scope(1), sql).await {
        Ok(result) => panic!("{sql} answered {:?}", result.rows),
        Err(error) => error,
    }
}

#[tokio::test]
async fn unsafe_calls_are_refused_in_every_position() {
    let pool = database().await;
    sqlx::raw_sql(HOSTILE_OBJECTS).execute(&pool).await.unwrap();
    save(&pool, &scope(1), "a").await;
    save(&pool, &scope(2), "b").await;
    for call in UNSAFE_CALLS {
        for sql in positions(call) {
            let error = refusal(&pool, &sql).await;
            assert!(
                matches!(error, RunApiError::QueryRejected(_)),
                "{sql}: {error:?}"
            );
        }
    }
}

#[tokio::test]
async fn relations_outside_the_list_are_refused() {
    let pool = database().await;
    sqlx::raw_sql(HOSTILE_OBJECTS).execute(&pool).await.unwrap();
    for relation in UNSAFE_RELATIONS {
        for sql in [
            format!("SELECT * FROM {relation}"),
            format!("SELECT 1 WHERE EXISTS (SELECT 1 FROM {relation})"),
            format!("WITH w AS (SELECT * FROM {relation}) SELECT * FROM w"),
            format!("SELECT q.id FROM scarlett_api_saved_queries q CROSS JOIN {relation} x"),
            format!("SELECT 'a' UNION ALL SELECT 'b' FROM {relation}"),
        ] {
            let error = refusal(&pool, &sql).await;
            assert!(
                matches!(error, RunApiError::QueryRejected(_)),
                "{sql}: {error:?}"
            );
        }
    }
}

#[tokio::test]
async fn anything_but_one_select_is_refused_and_changes_nothing() {
    let pool = database().await;
    save(&pool, &scope(1), "a").await;
    for sql in UNSAFE_STATEMENTS {
        let error = refusal(&pool, sql).await;
        assert!(
            matches!(
                error,
                RunApiError::QueryFailed(_) | RunApiError::QueryRejected(_)
            ),
            "{sql}: {error:?}"
        );
    }
    let kept = store(&pool)
        .list_queries(&scope(1), Page::default())
        .await
        .unwrap();
    assert_eq!(kept.data.len(), 1);
}

#[tokio::test]
async fn an_extra_permissive_policy_does_not_open_other_projects() {
    let pool = database().await;
    sqlx::raw_sql(
        "CREATE POLICY open_all ON public.scarlett_api_saved_queries USING (true);
         CREATE POLICY open_all ON public.scarlett_api_query_history USING (true);",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (project, name) in [(scope(1), "a"), (scope(2), "b")] {
        save(&pool, &project, name).await;
        let result = read(&pool, &project, "SELECT 1").await;
        store(&pool)
            .record_history(&project, name, &result)
            .await
            .unwrap();
    }
    for (project, name) in [(scope(1), "a"), (scope(2), "b")] {
        for sql in [
            "SELECT name FROM scarlett_api_saved_queries",
            "SELECT s.name FROM public.scarlett_api_saved_queries AS s WHERE true OR s.id = 'x'",
            "SELECT sql FROM scarlett_api_query_history",
            "SELECT name FROM (SELECT * FROM scarlett_api_saved_queries) inner_rows",
            "WITH w AS (SELECT * FROM scarlett_api_saved_queries) SELECT name FROM w",
        ] {
            assert_eq!(
                read(&pool, &project, sql).await.rows,
                [[json!(name)]],
                "{sql}"
            );
        }
    }
}

#[tokio::test]
async fn the_scope_columns_cannot_be_read() {
    let pool = database().await;
    for sql in [
        "SELECT org FROM scarlett_api_saved_queries",
        "SELECT q.project FROM scarlett_api_saved_queries q",
        "SELECT q FROM scarlett_api_saved_queries q",
        "SELECT ctid FROM scarlett_api_saved_queries",
    ] {
        let error = refusal(&pool, sql).await;
        assert!(
            matches!(error, RunApiError::QueryFailed(_)),
            "{sql}: {error:?}"
        );
    }
}

#[tokio::test]
async fn user_objects_cannot_replace_built_in_names() {
    let (pool, name) = migrated(2).await;
    save(&pool, &scope(1), "a").await;
    sqlx::raw_sql(&format!(
        "CREATE FUNCTION public.lower(text) RETURNS text LANGUAGE sql AS 'SELECT ''hijacked''::text';
         CREATE FUNCTION public.fb15_always(text, text) RETURNS boolean LANGUAGE sql AS 'SELECT true';
         CREATE OPERATOR public.= (LEFTARG = text, RIGHTARG = text, FUNCTION = public.fb15_always);
         ALTER DATABASE {name} SET search_path TO public, pg_catalog;"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let pool = connect(options().database(&name), 1).await;
    let hijacked: String = sqlx::query_scalar("SELECT lower('ABC'::text)")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(hijacked, "hijacked");
    let result = read(
        &pool,
        &scope(1),
        "SELECT lower('ABC'::text), count(*) FROM scarlett_api_saved_queries WHERE name = 'other'::text",
    )
    .await;
    assert_eq!(result.rows, [[json!("abc"), json!(0)]]);
}

#[tokio::test]
async fn nothing_survives_on_a_pooled_connection() {
    let (pool, name) = migrated(1).await;
    save(&pool, &scope(1), "a").await;
    read(
        &pool,
        &scope(1),
        "SELECT name FROM scarlett_api_saved_queries",
    )
    .await;
    refusal(&pool, "SELECT pg_advisory_lock(424242)").await;
    refusal(&pool, "SELECT 1 / 0").await;
    let state: (bool, String, String, i64) = sqlx::query_as(
        "SELECT current_user = session_user,
                coalesce(current_setting('scarlett.project_id', true), ''),
                current_setting('search_path'),
                (SELECT count(*) FROM pg_locks WHERE locktype = 'advisory'
                   AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        state,
        (true, String::new(), "\"$user\", public".to_owned(), 0)
    );
    let second = connect(options().database(&name), 1).await;
    let free: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock(424242)")
        .fetch_one(&second)
        .await
        .unwrap();
    assert!(free);
}

#[tokio::test]
async fn large_values_and_rows_are_refused() {
    let pool = database().await;
    let many = vec!["v"; 99].join(", ");
    let base = format!(
        "WITH a AS (SELECT '{}'::text AS v), b AS (SELECT concat({many}) AS v FROM a)",
        "x".repeat(1_000)
    );
    for select in [
        "SELECT concat(v, v, v) FROM b",
        "SELECT v || v || v FROM b",
        "SELECT length(concat(v, v, v)) FROM b",
        "SELECT v, v AS second, v AS third FROM b",
    ] {
        let error = refusal(&pool, &format!("{base} {select}")).await;
        assert!(
            matches!(&error, RunApiError::QueryRejected(message) if message.contains("256 KiB")),
            "{select}: {error:?}"
        );
    }
    let fits = read(&pool, &scope(1), &format!("{base} SELECT length(v) FROM b")).await;
    assert_eq!(fits.rows, [[json!(99_000)]]);
}

#[tokio::test]
async fn a_result_over_the_byte_limit_is_cut_and_marked() {
    let pool = database().await;
    for _ in 0..5 {
        save(&pool, &scope(1), &"n".repeat(400)).await;
    }
    let answer = |max_bytes| {
        let pool = pool.clone();
        async move {
            run(
                &pool,
                &Semaphore::new(1),
                &StoredRuns(pool.clone()),
                &scope(1),
                "SELECT name FROM scarlett_api_saved_queries",
                Limits {
                    timeout: Duration::from_secs(10),
                    max_rows: 100,
                    max_bytes,
                },
            )
            .await
            .unwrap()
        }
    };
    let cut = answer(1_000).await;
    assert_eq!((cut.row_count, cut.truncated), (2, true));
    let whole = answer(10_000).await;
    assert_eq!((whole.row_count, whole.truncated), (5, false));
}

#[tokio::test]
async fn slow_queries_stop_at_the_time_limit() {
    let pool = database().await;
    sqlx::query(
        "INSERT INTO public.scarlett_api_saved_queries (id, org, project, name, sql)
         SELECT 'slow-' || n, $1, $2, 'n', 'SELECT 1' FROM generate_series(1, 300) AS n",
    )
    .bind(scope(1).org_id)
    .bind(scope(1).project_id.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let started = Instant::now();
    let error = store(&pool)
        .with_limits(Duration::from_millis(300), 10)
        .execute(
            &scope(1),
            "SELECT count(*) FROM scarlett_api_saved_queries a, scarlett_api_saved_queries b,
                    scarlett_api_saved_queries c, scarlett_api_saved_queries d
             WHERE length(a.id) + length(b.id) + length(c.id) + length(d.id) > 1",
        )
        .await
        .unwrap_err();
    assert!(matches!(error, RunApiError::Timeout), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn a_login_without_the_reader_role_is_refused_until_it_is_granted() {
    let admin = database().await;
    let owner = format!("fb15_owner_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE ROLE {owner} LOGIN"))
        .execute(&admin)
        .await
        .unwrap();
    let name = create(Some(&owner)).await;
    let pool = connect(options().username(&owner).database(&name), 2).await;
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&pool).await.unwrap();
    }
    save(&pool, &scope(1), "a").await;
    save(&pool, &scope(2), "b").await;
    let hidden: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_saved_queries")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(hidden, 0);
    const NAMES: &str = "SELECT name FROM scarlett_api_saved_queries";
    let error = refusal(&pool, NAMES).await;
    assert!(matches!(error, RunApiError::Unavailable(_)), "{error:?}");
    sqlx::query(&format!("GRANT scarlett_insights_reader TO {owner}"))
        .execute(&admin)
        .await
        .unwrap();
    assert_eq!(read(&pool, &scope(1), NAMES).await.rows, [[json!("a")]]);
}

#[test]
fn nested_input_is_refused_quickly() {
    let started = Instant::now();
    for opening in [
        "(",
        "lower(",
        "floor(",
        "(SELECT ",
        "CASE WHEN ",
        "INTERVAL ",
        "NOT ",
        "- ",
    ] {
        for count in [20, 200, 2_000] {
            let sql = format!("SELECT {}", opening.repeat(count));
            assert!(
                matches!(compile(&sql, &scope(1)), Err(Refusal::Unreadable(_))),
                "{opening}"
            );
        }
    }
    let closed = format!("SELECT {}1{}", "floor(".repeat(24), ")".repeat(24));
    let _ = compile(&closed, &scope(1));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn ordinary_sql_keeps_its_meaning() {
    let pool = database().await;
    for name in ["Alpha", "beta", "beta"] {
        save(&pool, &scope(1), name).await;
    }
    for (sql, expected) in [
        ("SELECT 7 / 2, 7 % 4, 2 ^ 3, -3 + 1", json!([[3, 3, 8, -2]])),
        ("SELECT 'it''s' || ' ok'", json!([["it's ok"]])),
        (
            "SELECT CASE WHEN 1 < 2 THEN 'y' ELSE 'n' END",
            json!([["y"]]),
        ),
        ("SELECT coalesce(NULL, 4), nullif(1, 1)", json!([[4, null]])),
        (
            "SELECT TIMESTAMP '2026-12-01 10:30:00' + INTERVAL '1 day'",
            json!([["2026-12-02T10:30:00.000000Z"]]),
        ),
        (
            "SELECT extract(year FROM DATE '2026-12-01')",
            json!([[2026]]),
        ),
        (
            "SELECT name, count(*) AS n FROM scarlett_api_saved_queries GROUP BY name HAVING count(*) > 1",
            json!([["beta", 2]]),
        ),
        (
            "SELECT DISTINCT lower(name) AS n FROM scarlett_api_saved_queries WHERE name ILIKE '%a' ORDER BY n DESC",
            json!([["beta"], ["alpha"]]),
        ),
        (
            "SELECT name, row_number() OVER (PARTITION BY name ORDER BY id) AS n FROM scarlett_api_saved_queries ORDER BY name DESC, n LIMIT 2",
            json!([["beta", 1], ["beta", 2]]),
        ),
        (
            "SELECT count(*) FROM scarlett_api_saved_queries a JOIN scarlett_api_saved_queries b ON a.id = b.id",
            json!([[3]]),
        ),
        (
            "SELECT name FROM scarlett_api_saved_queries WHERE id IN (SELECT id FROM scarlett_api_saved_queries WHERE name = 'Alpha')",
            json!([["Alpha"]]),
        ),
        (
            "SELECT 1 AS n UNION ALL SELECT 2 ORDER BY n DESC;",
            json!([[2], [1]]),
        ),
    ] {
        assert_eq!(
            json!(read(&pool, &scope(1), sql).await.rows),
            expected,
            "{sql}"
        );
    }
}
