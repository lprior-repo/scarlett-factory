use std::str::FromStr;

use chrono::{DateTime, Utc};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const BASE: &str = include_str!("../../../../../migrations/0455-remote-sandboxes.sql");
const PROVISIONING: &str =
    include_str!("../../../../../migrations/0479-remote-sandbox-provisioning.sql");

struct Fixture {
    pool: PgPool,
    project_id: Uuid,
}

impl Fixture {
    async fn new() -> Option<Self> {
        let url = std::env::var("SCARLETT_PG_TEST_URL").ok()?;
        let options = PgConnectOptions::from_str(&url).ok()?;
        assert!(
            options.get_socket().is_some()
                || matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1"),
            "refusing a non-lab database"
        );
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .expect("connect PostgreSQL");
        let database = format!("fb08_sandbox_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {database}"))
            .execute(&admin)
            .await
            .expect("create lab database");
        drop(admin);
        let schema = format!("fb08_{}", Uuid::new_v4().simple());
        let options = options
            .database(&database)
            .options([("search_path", schema.as_str())]);
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("connect lab database");
        sqlx::query(&format!("CREATE SCHEMA {schema}"))
            .execute(&pool)
            .await
            .expect("create schema");
        Some(Self {
            pool,
            project_id: Uuid::new_v4(),
        })
    }

    async fn execute(&self, sql: &str) {
        sqlx::raw_sql(sql)
            .execute(&self.pool)
            .await
            .expect("apply migration");
    }

    async fn insert_row(&self, provider: &str, native_id: &str, run_id: Uuid) {
        sqlx::query(
            "INSERT INTO public.scarlett_remote_sandboxes
             (provider,native_id,org_id,project_id,run_id,working_directory)
             VALUES ($1,$2,'org',$3,$4,'/workspace')",
        )
        .bind(provider)
        .bind(native_id)
        .bind(self.project_id)
        .bind(run_id)
        .execute(&self.pool)
        .await
        .expect("insert sandbox row");
    }
}

fn requested_at(row: &sqlx::postgres::PgRow) -> Option<DateTime<Utc>> {
    row.try_get("delete_requested_at").expect("timestamp")
}

#[tokio::test]
async fn provisioning_migration_upgrades_filled_base_rows() {
    let Some(fixture) = Fixture::new().await else {
        return;
    };
    fixture.execute(BASE).await;
    let run_id = Uuid::new_v4();
    let duplicate_run = Uuid::new_v4();
    fixture.insert_row("daytona", "sandbox-1", run_id).await;
    fixture
        .insert_row("docker", "sandbox-2", duplicate_run)
        .await;
    fixture
        .insert_row("daytona", "sandbox-3", duplicate_run)
        .await;

    fixture.execute(PROVISIONING).await;
    fixture.execute(PROVISIONING).await;

    let filled = sqlx::query(
        "SELECT id,state,native_id,working_directory,delete_requested_at
         FROM public.scarlett_remote_sandboxes WHERE native_id='sandbox-1'",
    )
    .fetch_one(&fixture.pool)
    .await
    .expect("filled row");
    assert!(filled.try_get::<Uuid, _>("id").is_ok());
    assert_eq!(filled.get::<String, _>("state"), "ready");
    assert_eq!(filled.get::<String, _>("native_id"), "sandbox-1");
    assert_eq!(filled.get::<String, _>("working_directory"), "/workspace");
    assert!(
        requested_at(&filled).is_none(),
        "the retained row stays active"
    );

    let duplicates = sqlx::query(
        "SELECT state,delete_requested_at FROM public.scarlett_remote_sandboxes
         WHERE run_id=$1 ORDER BY created_at,id",
    )
    .bind(duplicate_run)
    .fetch_all(&fixture.pool)
    .await
    .expect("duplicate rows");
    assert_eq!(duplicates.len(), 2, "no row may be deleted");
    assert_eq!(
        duplicates
            .iter()
            .filter(|row| requested_at(row).is_some())
            .count(),
        1,
        "exactly one row stays active"
    );

    let key = sqlx::query(
        "SELECT a.attname FROM pg_constraint c
         JOIN pg_class t ON t.oid=c.conrelid
         JOIN pg_namespace n ON n.oid=t.relnamespace
         JOIN unnest(c.conkey) AS k(attnum) ON true
         JOIN pg_attribute a ON a.attrelid=t.oid AND a.attnum=k.attnum
         WHERE n.nspname='public' AND t.relname='scarlett_remote_sandboxes'
           AND c.contype='p' ORDER BY k.attnum",
    )
    .fetch_all(&fixture.pool)
    .await
    .expect("primary key");
    assert_eq!(key.len(), 1);
    assert_eq!(key[0].get::<String, _>("attname"), "id");

    let conflict = sqlx::query(
        "INSERT INTO public.scarlett_remote_sandboxes
         (provider,org_id,project_id,run_id,state)
         SELECT provider,org_id,project_id,run_id,'creating'
         FROM public.scarlett_remote_sandboxes WHERE native_id='sandbox-1'",
    )
    .execute(&fixture.pool)
    .await;
    assert!(
        conflict.is_err(),
        "a second active row for one run is rejected"
    );

    let creating = sqlx::query(
        "INSERT INTO public.scarlett_remote_sandboxes
         (provider,org_id,project_id,run_id,state)
         VALUES ('docker','org',$1,$2,'creating') RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .fetch_one(&fixture.pool)
    .await
    .expect("creating row with null remote identity");
    assert!(creating.try_get::<Uuid, _>("id").is_ok());

    let unfit = sqlx::query(
        "INSERT INTO public.scarlett_remote_sandboxes
         (provider,org_id,project_id,run_id,state)
         VALUES ('docker','org',$1,$2,'ready')",
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&fixture.pool)
    .await;
    assert!(unfit.is_err(), "a ready row needs a remote identity");
}
