use replay_db_rs::{ReplayDb, ToolPaths};
use sqlx::postgres::PgPoolOptions;

use super::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const SCOPE: Scope<'_> = Scope {
    namespace: "local",
    resource_id: "resource-a",
};
const QUERY: &[f32] = &[1.0, 0.0, 0.0];
const ORTHOGONAL: &[f32] = &[0.0, 1.0, 0.0];

async fn database() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPoolOptions::new()
        .max_connections(2)
        .connect(&db.url())
        .await?;
    Ok((db, pool))
}

async fn install_fixture(pool: &PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    if let Ok(path) = std::env::var("SCARLETT_MEMORY_VECTOR_TEST_CONTROL_PATH") {
        sqlx::query("SELECT set_config('extension_control_path', $1, false)")
            .bind(path)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::raw_sql(
        r#"CREATE SCHEMA "vector ops";
           CREATE EXTENSION vector SCHEMA "vector ops";
           CREATE TABLE public.memory_messages_3 (
               id serial PRIMARY KEY,
               vector_id text NOT NULL,
               embedding "vector ops".vector(3),
               metadata jsonb DEFAULT '{}'::jsonb,
               namespace varchar(255) NOT NULL DEFAULT 'default',
               UNIQUE (namespace, vector_id)
           );"#,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL binaries"]
async fn memory_vectors_reject_missing_or_fake_storage_and_invalid_inputs() -> TestResult {
    let (db, pool) = database().await?;
    assert!(matches!(
        MessageVectors::new(&pool, 0),
        Err(Error::Dimension)
    ));
    let vectors = MessageVectors::new(&pool, 3)?;
    for invalid in [
        &[1.0, 0.0][..],
        &[0.0; 3],
        &[f32::NAN, 0.0, 1.0],
        &[f32::MAX; 3],
    ] {
        assert!(matches!(
            vectors.lookup(SCOPE, None, invalid, 1).await,
            Err(Error::Embedding)
        ));
    }
    assert!(matches!(
        vectors.lookup(SCOPE, None, QUERY, 0).await,
        Err(Error::Limit)
    ));
    assert!(matches!(
        vectors.lookup(SCOPE, Some(""), QUERY, 1).await,
        Err(Error::Identifier)
    ));
    assert!(matches!(
        vectors.lookup(SCOPE, None, QUERY, 1).await,
        Err(Error::UnsupportedStorage)
    ));
    db.apply(
        "CREATE DOMAIN public.vector AS real[];
         CREATE TABLE public.memory_messages_3 (namespace varchar(255) NOT NULL, vector_id text NOT NULL,
           embedding public.vector, metadata jsonb, UNIQUE (namespace, vector_id));",
    )
    .await?;
    assert!(matches!(
        vectors.upsert(SCOPE, row("v", "thread", QUERY)).await,
        Err(Error::UnsupportedStorage)
    ));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.memory_messages_3")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 0);
    pool.close().await;
    db.stop().await?;
    Ok(())
}

fn row<'a>(id: &'a str, thread: &'a str, embedding: &'a [f32]) -> Write<'a> {
    Write {
        thread_id: thread,
        message_id: "message-1",
        vector_id: id,
        embedding,
    }
}

#[tokio::test]
#[ignore = "requires pgvector installed or SCARLETT_MEMORY_VECTOR_TEST_CONTROL_PATH for PostgreSQL 18+"]
async fn memory_vectors_rank_and_upsert_with_real_pgvector() -> TestResult {
    let (db, pool) = database().await?;
    install_fixture(&pool).await?;
    let vectors = MessageVectors::new(&pool, 3)?;
    let foreign_resource = Scope {
        resource_id: "foreign",
        ..SCOPE
    };
    let foreign_namespace = Scope {
        namespace: "foreign",
        ..SCOPE
    };
    vectors
        .upsert(SCOPE, row("near", "thread-a", &[3.0, 4.0, 0.0]))
        .await?;
    vectors
        .upsert(SCOPE, row("far", "thread-a", ORTHOGONAL))
        .await?;
    vectors
        .upsert(SCOPE, row("sibling", "thread-b", QUERY))
        .await?;
    vectors
        .upsert(foreign_resource, row("foreign", "thread-a", QUERY))
        .await?;
    vectors
        .upsert(foreign_namespace, row("near", "thread-a", QUERY))
        .await?;
    seed_exclusions(&pool).await?;

    let hits = vectors.lookup(SCOPE, Some("thread-a"), QUERY, 2).await?;
    let [first, second] = hits.as_slice() else {
        panic!("expected two hits: {hits:?}")
    };
    assert_eq!(
        (&*first.vector_id, &*first.thread_id, &*first.message_id),
        ("near", "thread-a", "message-1")
    );
    assert!((first.score - 0.6).abs() < 1e-6);
    assert_eq!((&*second.vector_id, second.score), ("far", 0.0));
    let hits = vectors.lookup(SCOPE, None, QUERY, 1).await?;
    assert_eq!(ranked_ids(&hits), ["sibling"]);
    assert!(
        vectors
            .lookup(SCOPE, Some("unknown'"), QUERY, 1)
            .await?
            .is_empty()
    );

    assert!(matches!(
        vectors.upsert(SCOPE, row("near", "thread-b", QUERY)).await,
        Err(Error::Conflict)
    ));
    assert!(matches!(
        vectors
            .upsert(foreign_resource, row("near", "thread-a", QUERY))
            .await,
        Err(Error::Conflict)
    ));
    let mut conflicting_message = row("near", "thread-a", QUERY);
    conflicting_message.message_id = "different-message";
    assert!(matches!(
        vectors.upsert(SCOPE, conflicting_message).await,
        Err(Error::Conflict)
    ));
    let hits = vectors.lookup(SCOPE, Some("thread-a"), QUERY, 1).await?;
    assert!((hits[0].score - 0.6).abs() < 1e-6);
    sqlx::query(
        "UPDATE public.memory_messages_3 SET metadata = metadata || '{\"content\":\"unrelated text\"}'::jsonb
         WHERE namespace = 'local' AND vector_id = 'far'",
    )
    .execute(&pool)
    .await?;
    vectors.upsert(SCOPE, row("far", "thread-a", QUERY)).await?;
    let content: String = sqlx::query_scalar(
        "SELECT metadata->>'content' FROM public.memory_messages_3 WHERE namespace = 'local' AND vector_id = 'far'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(content, "unrelated text");
    let hits = vectors.lookup(SCOPE, Some("thread-a"), QUERY, 1).await?;
    assert_eq!((&*hits[0].vector_id, hits[0].score), ("far", 1.0));
    let hits = vectors.lookup(SCOPE, None, QUERY, 2).await?;
    assert_eq!(ranked_ids(&hits), ["far", "sibling"]);
    let hits = vectors.lookup(foreign_namespace, None, QUERY, 1).await?;
    assert_eq!((&*hits[0].vector_id, hits[0].score), ("near", 1.0));
    pool.close().await;
    db.stop().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires pgvector installed or SCARLETT_MEMORY_VECTOR_TEST_CONTROL_PATH for PostgreSQL 18+"]
async fn memory_vectors_reject_legacy_vector_id_uniqueness() -> TestResult {
    let (db, pool) = database().await?;
    install_fixture(&pool).await?;
    db.apply("ALTER TABLE public.memory_messages_3 ADD UNIQUE (vector_id);")
        .await?;
    let vectors = MessageVectors::new(&pool, 3)?;
    assert!(matches!(
        vectors.lookup(SCOPE, None, QUERY, 1).await,
        Err(Error::UnsupportedStorage)
    ));
    assert!(matches!(
        vectors.upsert(SCOPE, row("v", "thread-a", QUERY)).await,
        Err(Error::UnsupportedStorage)
    ));
    pool.close().await;
    db.stop().await?;
    Ok(())
}

fn ranked_ids(hits: &[Hit]) -> Vec<&str> {
    hits.iter().map(|hit| hit.vector_id.as_str()).collect()
}

async fn seed_exclusions(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(
        r#"INSERT INTO public.memory_messages_3 (namespace, vector_id, embedding, metadata) VALUES
            ('local', 'zero', '[0,0,0]', '{"resource_id":"resource-a","thread_id":"thread-a","message_id":"zero"}'),
            ('local', 'unscoped', '[1,0,0]', '{"thread_id":"thread-a","message_id":"unscoped"}'),
            ('local', 'malformed', '[1,0,0]', '{"resource_id":["resource-a"],"thread_id":"thread-a","message_id":"malformed"}');"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}
