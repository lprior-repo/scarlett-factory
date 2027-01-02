use super::*;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const MIGRATION: &str = include_str!("../../../../migrations/0130-api-blobs.sql");

#[test]
fn hashes_are_lowercase_and_case_insensitive() {
    let hash = BlobHash::of(b"hello");
    assert_eq!(
        hash.as_str(),
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    assert_eq!(
        hash.as_str()
            .to_ascii_uppercase()
            .parse::<BlobHash>()
            .unwrap(),
        hash
    );
    assert!("xyz".parse::<BlobHash>().is_err());
}

struct Fixture {
    admin: PgPool,
    pool: PgPool,
    options: PgConnectOptions,
    database: String,
}

impl Fixture {
    async fn new() -> Self {
        let url = std::env::var("SCARLETT_PG_TEST_URL")
            .expect("SCARLETT_PG_TEST_URL must name the disposable PostgreSQL database");
        let options = PgConnectOptions::from_str(&url).expect("valid PostgreSQL URL");
        assert!(
            options.get_socket().is_some()
                || matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1")
        );
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await
            .expect("connect PostgreSQL");
        let database = format!("fb07_blobs_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {database}"))
            .execute(&admin)
            .await
            .expect("create database");
        let options = options.database(&database);
        let pool = Self::connect(&options).await;
        sqlx::raw_sql(MIGRATION)
            .execute(&pool)
            .await
            .expect("install migration");
        Self {
            admin,
            pool,
            options,
            database,
        }
    }

    async fn connect(options: &PgConnectOptions) -> PgPool {
        PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options.clone())
            .await
            .expect("connect database")
    }

    async fn delete(&self, run: Uuid) {
        let mut transaction = self.pool.begin().await.unwrap();
        delete_for_run(&mut transaction, run).await.unwrap();
        transaction.commit().await.unwrap();
    }

    async fn rows(&self, run: Uuid) -> i64 {
        sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM public.scarlett_api_blob_owners WHERE run_id = $1)
                  + (SELECT count(*) FROM public.scarlett_api_artifact_captures WHERE run_id = $1)
                  + (SELECT count(*) FROM public.scarlett_api_blob_captures WHERE run_id = $1)
                  + (SELECT count(*) FROM public.scarlett_api_artifact_objects WHERE run_id = $1)",
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await
        .unwrap()
    }

    async fn close(self) {
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.database))
            .execute(&self.admin)
            .await
            .expect("drop database");
        self.admin.close().await;
    }
}

fn key() -> ArtifactKey {
    ArtifactKey {
        stage_id: "verify@1".into(),
        retry: 1,
        relative_path: "src/lib.rs".into(),
    }
}

fn capture(run_id: Uuid, hash: &BlobHash) -> CaptureEntry {
    CaptureEntry {
        run_id,
        stage_id: "verify@1".into(),
        retry: 1,
        relative_path: "src/lib.rs".into(),
        hash: hash.clone(),
        size: 5,
        source: CaptureSource::Blob,
    }
}

#[tokio::test]
async fn postgres_store_is_idempotent_and_separates_capture_namespaces() {
    let fixture = Fixture::new().await;
    let store = BlobStore::new(fixture.pool.clone());
    let (run, other) = (Uuid::new_v4(), Uuid::new_v4());
    let hash = store.write(run, b"hello").await.unwrap();
    assert_eq!(store.write(run, b"hello").await.unwrap(), hash);
    assert_eq!(
        store.read(run, &hash).await.unwrap().as_deref(),
        Some(b"hello".as_slice())
    );
    assert!(!store.put_capture(run, &hash, b"mismatch").await.unwrap());
    assert!(store.put_capture(run, &hash, b"hello").await.unwrap());
    assert!(store.put_capture(run, &hash, b"hello").await.unwrap());
    assert_eq!(
        store.read_capture(run, &hash).await.unwrap().as_deref(),
        Some(b"hello".as_slice())
    );
    assert_eq!(store.read_capture(other, &hash).await.unwrap(), None);
    store.put_historical(run, &key(), b"legacy").await.unwrap();
    store.record_capture(&capture(run, &hash)).await.unwrap();
    assert_eq!(
        store.list_captures(run).await.unwrap(),
        [capture(run, &hash)]
    );
    assert_eq!(
        store.list_historical(run).await.unwrap(),
        [HistoricalEntry {
            key: key(),
            size: 6
        }]
    );
    assert_eq!(
        store.read_historical(run, &key()).await.unwrap().as_deref(),
        Some(b"legacy".as_slice())
    );
    store.delete_capture(run, &hash).await.unwrap();
    assert_eq!(store.read_capture(run, &hash).await.unwrap(), None);
    assert_eq!(
        store.read(run, &hash).await.unwrap().as_deref(),
        Some(b"hello".as_slice())
    );
    fixture.close().await;
}

#[tokio::test]
async fn a_digest_is_readable_only_by_runs_that_stored_or_were_given_it() {
    let fixture = Fixture::new().await;
    let store = BlobStore::new(fixture.pool.clone());
    let (owner, stranger, child) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let hash = store.write(owner, b"secret").await.unwrap();
    assert_eq!(store.read(stranger, &hash).await.unwrap(), None);
    assert!(matches!(
        store.record_capture(&capture(stranger, &hash)).await,
        Err(BlobError::NotOwned)
    ));
    assert!(matches!(
        store.give(stranger, child, &hash).await,
        Err(BlobError::NotOwned)
    ));
    assert_eq!(fixture.rows(stranger).await, 0);
    assert_eq!(store.read(child, &hash).await.unwrap(), None);
    store.give(owner, child, &hash).await.unwrap();
    assert_eq!(
        store.read(child, &hash).await.unwrap().as_deref(),
        Some(b"secret".as_slice())
    );
    assert_eq!(store.read(stranger, &hash).await.unwrap(), None);
    fixture.close().await;
}

#[tokio::test]
async fn deleting_one_run_keeps_shared_content_for_the_other() {
    let fixture = Fixture::new().await;
    let store = BlobStore::new(fixture.pool.clone());
    let (deleted, kept) = (Uuid::new_v4(), Uuid::new_v4());
    let hash = BlobHash::of(b"hello");
    for run in [deleted, kept] {
        store.write(run, b"hello").await.unwrap();
        store.put_capture(run, &hash, b"hello").await.unwrap();
        store.put_historical(run, &key(), b"legacy").await.unwrap();
        store.record_capture(&capture(run, &hash)).await.unwrap();
    }
    fixture.delete(deleted).await;
    assert_eq!(fixture.rows(deleted).await, 0);
    assert_eq!(store.read(deleted, &hash).await.unwrap(), None);
    assert_eq!(fixture.rows(kept).await, 4);
    assert_eq!(
        store.read(kept, &hash).await.unwrap().as_deref(),
        Some(b"hello".as_slice())
    );
    fixture.delete(kept).await;
    assert_eq!(store.read(kept, &hash).await.unwrap(), None);
    let content: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_blobs")
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(content, 1);
    fixture.close().await;
}

#[tokio::test]
async fn a_rolled_back_deletion_keeps_the_run_and_a_committed_one_refuses_writes() {
    let fixture = Fixture::new().await;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    let hash = store.write(run, b"hello").await.unwrap();
    let mut transaction = fixture.pool.begin().await.unwrap();
    delete_for_run(&mut transaction, run).await.unwrap();
    transaction.rollback().await.unwrap();
    assert!(store.read(run, &hash).await.unwrap().is_some());
    assert!(store.put_capture(run, &hash, b"hello").await.unwrap());
    fixture.delete(run).await;
    fixture.delete(run).await;
    assert!(matches!(
        store.write(run, b"hello").await,
        Err(BlobError::RunDeleted)
    ));
    assert!(matches!(
        store.put_capture(run, &hash, b"hello").await,
        Err(BlobError::RunDeleted)
    ));
    assert!(matches!(
        store.put_historical(run, &key(), b"late").await,
        Err(BlobError::RunDeleted)
    ));
    assert_eq!(fixture.rows(run).await, 0);
    fixture.close().await;
}

#[tokio::test]
async fn an_upload_racing_an_open_deletion_waits_and_leaves_no_orphan() {
    let fixture = Fixture::new().await;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    let mut transaction = fixture.pool.begin().await.unwrap();
    delete_for_run(&mut transaction, run).await.unwrap();
    let upload = tokio::spawn({
        let store = store.clone();
        async move { store.write(run, b"hello").await }
    });
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        if waiting {
            break;
        }
        assert!(!upload.is_finished());
        tokio::task::yield_now().await;
    }
    transaction.commit().await.unwrap();
    assert!(matches!(upload.await.unwrap(), Err(BlobError::RunDeleted)));
    assert_eq!(fixture.rows(run).await, 0);

    for _ in 0..10 {
        let run = Uuid::new_v4();
        let hash = BlobHash::of(b"race");
        let uploads = (0..4).map(|_| {
            let store = store.clone();
            let hash = hash.clone();
            tokio::spawn(async move {
                let _ = store.write(run, b"race").await;
                let _ = store.put_capture(run, &hash, b"race").await;
            })
        });
        let uploads = uploads.collect::<Vec<_>>();
        fixture.delete(run).await;
        for upload in uploads {
            upload.await.unwrap();
        }
        assert_eq!(fixture.rows(run).await, 0);
    }
    fixture.close().await;
}

#[tokio::test]
async fn postgres_migration_survives_reopen_and_reapply() {
    let mut fixture = Fixture::new().await;
    let run = Uuid::new_v4();
    let hash = BlobStore::new(fixture.pool.clone())
        .write(run, b"persistent")
        .await
        .unwrap();
    fixture.pool.close().await;
    fixture.pool = Fixture::connect(&fixture.options).await;
    sqlx::raw_sql(MIGRATION)
        .execute(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(
        BlobStore::new(fixture.pool.clone())
            .read(run, &hash)
            .await
            .unwrap()
            .as_deref(),
        Some(b"persistent".as_slice())
    );
    fixture.close().await;
}
