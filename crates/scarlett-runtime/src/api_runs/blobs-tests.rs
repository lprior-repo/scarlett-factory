use super::*;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

const BLOBS: &str = include_str!("../../../../migrations/0130-api-blobs.sql");
const RUNS: &str = include_str!("../../../../migrations/0100-api-runs.sql");
const CHANGES: &str = include_str!("../../../../migrations/0255-api-run-changes.sql");
const LINEAGE: &str = include_str!("../../../../migrations/0485-fb09-run-lineage.sql");
const COVERAGE: &str = include_str!("../../../../migrations/0486-fb07-capture-coverage.sql");
const ORG: &str = "org";
const PROJECT: &str = "project";
const OTHER_PROJECT: &str = "other-project";

#[path = "checkpoint_notice_tests.rs"]
mod checkpoint_notice_tests;

#[path = "capture_limits_tests.rs"]
mod capture_limits_tests;

#[test]
fn selection_is_smallest_first_and_inclusive() {
    let entry = |path: &str, size: u64| CaptureEntry {
        run_id: Uuid::new_v4(),
        stage_id: "stage".into(),
        retry: 0,
        relative_path: path.into(),
        hash: BlobHash::of(&[1]),
        size,
        source: CaptureSource::Blob,
    };
    let picked = select_within_budget(
        vec![entry("big", 10), entry("small", 3), entry("mid", 5), entry("huge", 100)],
        10,
        8,
    );
    let paths: Vec<_> = picked.iter().map(|e| e.relative_path.as_str()).collect();
    assert_eq!(paths, vec!["small", "mid"]);
}

#[test]
fn capture_read_obeys_actual_file_size_after_selection() -> Result<(), Box<dyn std::error::Error>> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("growing");
    std::fs::write(&path, b"small")?;
    let root = std::fs::File::open(directory.path())?;
    assert_eq!(read_capture_file(&root, std::path::Path::new("growing"), 5)?.as_deref(), Some(b"small".as_slice()));
    std::fs::write(&path, b"larger")?;
    assert_eq!(read_capture_file(&root, std::path::Path::new("growing"), 5)?, None);
    assert_eq!(read_capture_file(&root, std::path::Path::new("growing"), 3)?, None);
    Ok(())
}

#[test]
fn capture_rejects_replaced_symlinks() -> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    std::fs::write(outside.path().join("secret"), b"secret")?;
    std::fs::create_dir(root.path().join("nested"))?;
    std::fs::write(root.path().join("nested/file"), b"safe")?;
    let handle = std::fs::File::open(root.path())?;
    let mut entries = Vec::new();
    collect_workspace_files(&handle, std::path::Path::new(""), &mut entries)?;
    assert_eq!(entries.len(), 1);
    std::fs::remove_file(root.path().join("nested/file"))?;
    std::os::unix::fs::symlink(outside.path().join("secret"), root.path().join("nested/file"))?;
    assert!(read_capture_file(&handle, std::path::Path::new("nested/file"), 100).is_err());
    std::fs::remove_file(root.path().join("nested/file"))?;
    std::fs::remove_dir(root.path().join("nested"))?;
    std::os::unix::fs::symlink(outside.path(), root.path().join("nested"))?;
    assert!(read_capture_file(&handle, std::path::Path::new("nested/secret"), 100).is_err());
    Ok(())
}

#[test]
fn hashes_are_lowercase_and_case_insensitive() -> Result<(), Box<dyn std::error::Error>> {
    let hash = BlobHash::of(b"hello");
    assert_eq!(
        hash.as_str(),
        "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
    assert_eq!(
        hash.as_str()
            .to_ascii_uppercase()
            .parse::<BlobHash>()?,
        hash
    );
    assert!("xyz".parse::<BlobHash>().is_err());
    Ok(())
}

struct Fixture {
    admin: PgPool,
    pool: PgPool,
    options: PgConnectOptions,
    database: String,
}

impl Fixture {
    async fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let url = std::env::var("SCARLETT_PG_TEST_URL")?;
        let options = PgConnectOptions::from_str(&url)?;
        assert!(
            options.get_socket().is_some()
                || matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1")
        );
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect_with(options.clone())
            .await?;
        let database = format!("fb07_blobs_{}", Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {database}"))
            .execute(&admin)
            .await?;
        let options = options.database(&database);
        let pool = Self::connect(&options).await?;
        crate::flow::store::schema::install(&pool)
            .await?;
        for migration in [RUNS, BLOBS, CHANGES, LINEAGE, COVERAGE] {
            sqlx::raw_sql(migration)
                .execute(&pool)
                .await?;
        }
        Ok(Self {
            admin,
            pool,
            options,
            database,
        })
    }

    async fn connect(options: &PgConnectOptions) -> Result<PgPool, Box<dyn std::error::Error>> {
        PgPoolOptions::new()
            .max_connections(8)
            .connect_with(options.clone())
            .await
            .map_err(Into::into)
    }

    async fn register(&self, run: Uuid) -> Result<(), Box<dyn std::error::Error>> {
        self.register_in(PROJECT, run).await?;
        Ok(())
    }

    async fn register_in(&self, project: &str, run: Uuid) -> Result<(), Box<dyn std::error::Error>> {
        sqlx::query("INSERT INTO flow.graph (digest, source, body) VALUES ($1, '', $1) ON CONFLICT DO NOTHING")
            .bind([0_u8; 32].as_slice())
            .execute(&self.pool)
            .await?;
        sqlx::query("INSERT INTO flow.shard (shard, slot, engine_version) VALUES (0, 0, 1) ON CONFLICT DO NOTHING")
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO flow.run (run_id, shard, project_id, start_key, graph_digest, engine_version)
             VALUES ($1, 0, $2, $3, $4, 1)",
        )
        .bind(run)
        .bind(project)
        .bind(run.to_string())
        .bind([0_u8; 32].as_slice())
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_runs
                 (org, project_id, run_id, request_digest, title)
             VALUES ($1, $2, $3, $4, 'run')",
        )
        .bind(ORG)
        .bind(project)
        .bind(run)
        .bind([0_u8; 32].as_slice())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    fn scope(&self, run: Uuid) -> RunScope<'static> {
        RunScope::new(ORG, PROJECT, run)
    }

    async fn delete(&self, run: Uuid) -> Result<(), Box<dyn std::error::Error>> {
        let mut transaction = self.pool.begin().await?;
        delete_for_run(&mut transaction, self.scope(run))
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn rows(&self, run: Uuid) -> Result<i64, Box<dyn std::error::Error>> {
        sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM public.scarlett_api_blob_owners WHERE run_id = $1)
                  + (SELECT count(*) FROM public.scarlett_api_artifact_captures WHERE run_id = $1)
                  + (SELECT count(*) FROM public.scarlett_api_blob_captures WHERE run_id = $1)
                  + (SELECT count(*) FROM public.scarlett_api_artifact_objects WHERE run_id = $1)",
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await
        .map_err(Into::into)
    }

    async fn close(self) -> Result<(), Box<dyn std::error::Error>> {
        self.pool.close().await;
        sqlx::query(&format!("DROP DATABASE {} WITH (FORCE)", self.database))
            .execute(&self.admin)
            .await?;
        self.admin.close().await;
        Ok(())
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
async fn restoring_missing_history_does_not_create_an_empty_object() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let missing = HistoricalEntry { key: key(), size: 6 };
    store.restore_historical(scope, &[missing]).await?;
    assert_eq!(store.read_historical(scope, &key()).await?, None);
    assert!(store.list_historical(scope).await?.is_empty());
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn workspace_upload_failure_rolls_back_and_retry_preserves_source() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("result.txt");
    std::fs::write(&path, b"hello")?;
    sqlx::raw_sql("CREATE FUNCTION reject_capture() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'upload failed'; END $$; CREATE TRIGGER reject_capture BEFORE INSERT ON public.scarlett_api_blobs FOR EACH ROW EXECUTE FUNCTION reject_capture()")
        .execute(&fixture.pool).await?;
    assert!(capture_workspace(&store, scope, "verify@1", 1, directory.path(), 100, 100).await.is_err());
    assert!(store.list_captures(scope).await?.is_empty());
    assert_eq!(store.read(scope, &BlobHash::of(b"hello")).await?, None);
    assert_eq!(std::fs::read(&path)?, b"hello");
    sqlx::query("DROP TRIGGER reject_capture ON public.scarlett_api_blobs")
        .execute(&fixture.pool).await?;
    let captured = capture_workspace(&store, scope, "verify@1", 1, directory.path(), 100, 100).await?;
    assert_eq!(captured.len(), 1);
    assert_eq!(store.list_captures(scope).await?, captured);
    assert_eq!(store.read(scope, &BlobHash::of(b"hello")).await?.as_deref(), Some(b"hello".as_slice()));
    assert_eq!(std::fs::read(&path)?, b"hello");
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn failed_artifact_upload_preserves_source_and_retry_records_capture() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("result.txt");
    std::fs::write(&path, b"hello")?;
    let hash = BlobHash::of(b"hello");
    let mut entry = capture(run, &hash);
    entry.relative_path = "result.txt".into();
    entry.source = CaptureSource::Object;
    assert!(!store.put_capture(scope, &hash, b"wrong").await?);
    assert!(matches!(store.record_capture(scope, &entry).await, Err(BlobError::NotOwned)));
    assert!(store.list_captures(scope).await?.is_empty());
    assert_eq!(std::fs::read(&path)?, b"hello");
    let bytes = std::fs::read(&path)?;
    assert!(store.put_capture(scope, &hash, &bytes).await?);
    store.record_capture(scope, &entry).await?;
    assert_eq!(store.list_captures(scope).await?, vec![entry]);
    assert_eq!(store.read_capture(scope, &hash).await?, Some(bytes));
    assert_eq!(std::fs::read(&path)?, b"hello");
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn workspace_capture_keeps_smallest_files_within_budgets() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let directory = tempfile::tempdir()?;
    for (path, bytes) in [("a-large", &b"12345678"[..]), ("b-small", &b"123"[..]),
        ("c-medium", &b"12345"[..]), ("d-oversize", &b"123456789"[..])] {
        std::fs::write(directory.path().join(path), bytes)?;
    }
    let captured = capture_workspace(&store, scope, "verify@1", 1, directory.path(), 8, 8).await?;
    let paths: Vec<_> = captured.iter().map(|entry| entry.relative_path.as_str()).collect();
    assert_eq!(paths, ["b-small", "c-medium"]);
    let stored = store.list_captures(scope).await?;
    assert_eq!(stored.len(), 2);
    for entry in &captured {
        assert!(stored.contains(entry));
        let content = store.read(scope, &entry.hash).await?.ok_or("missing stored capture bytes")?;
        assert_eq!(content.len() as u64, entry.size);
    }
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn resumed_capture_preserves_historical_source_and_isolates_new_run() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let resumed = Uuid::new_v4();
    let fresh = Uuid::new_v4();
    fixture.register(resumed).await?;
    fixture.register(fresh).await?;
    let old_run = fixture.scope(resumed);
    let new_run = fixture.scope(fresh);
    let directory = tempfile::tempdir()?;
    std::fs::write(directory.path().join("result.txt"), b"hello")?;
    let historical_key = ArtifactKey {
        stage_id: "verify@1".into(), retry: 1, relative_path: "result.txt".into(),
    };
    store.put_historical(old_run, &historical_key, b"hello").await?;
    let historical = CaptureEntry {
        run_id: resumed, stage_id: historical_key.stage_id.clone(), retry: 1,
        relative_path: historical_key.relative_path.clone(), hash: BlobHash::of(b"hello"),
        size: 5, source: CaptureSource::Object,
    };
    assert!(store.put_capture(old_run, &historical.hash, b"hello").await?);
    store.record_capture(old_run, &historical).await?;
    let captured = capture_workspace(&store, old_run, "verify@1", 1, directory.path(), 100, 100).await?;
    assert!(captured.is_empty());
    assert_eq!(store.list_captures(old_run).await?, vec![historical.clone()]);
    assert_eq!(store.read_historical(old_run, &historical_key).await?.as_deref(), Some(b"hello".as_slice()));
    assert_eq!(store.read_capture(old_run, &historical.hash).await?.as_deref(), Some(b"hello".as_slice()));
    assert_eq!(store.read(old_run, &historical.hash).await?, None);
    let captured = capture_workspace(&store, new_run, "verify@1", 1, directory.path(), 100, 100).await?;
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].source, CaptureSource::Blob);
    assert_eq!(store.read(new_run, &captured[0].hash).await?.as_deref(), Some(b"hello".as_slice()));
    assert_eq!(store.read_historical(new_run, &historical_key).await?, None);
    assert_eq!(store.read_capture(new_run, &historical.hash).await?, None);
    assert_eq!(store.list_captures(old_run).await?, vec![historical]);
    fixture.close().await?;
    Ok(())
}
#[tokio::test]
async fn concurrent_workspace_captures_upload_and_record_once() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let directory = tempfile::tempdir()?;
    std::fs::write(directory.path().join("result.txt"), b"concurrent")?;
    sqlx::raw_sql("CREATE SEQUENCE capture_upload_count; CREATE FUNCTION count_capture_upload() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM nextval('capture_upload_count'); RETURN NEW; END $$; CREATE TRIGGER count_capture_upload BEFORE INSERT OR UPDATE ON public.scarlett_api_blobs FOR EACH ROW EXECUTE FUNCTION count_capture_upload();")
        .execute(&fixture.pool).await?;
    let (first, second) = tokio::join!(
        capture_workspace(&store, scope, "verify@1", 1, directory.path(), 100, 100),
        capture_workspace(&store, scope, "verify@1", 1, directory.path(), 100, 100),
    );
    let first = first?;
    let second = second?;
    assert_eq!(first.len() + second.len(), 1);
    let entries = store.list_captures(scope).await?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].relative_path, "result.txt");
    assert_eq!(store.read(scope, &entries[0].hash).await?.as_deref(), Some(b"concurrent".as_slice()));
    let uploads: i64 = sqlx::query_scalar("SELECT last_value FROM capture_upload_count")
        .fetch_one(&fixture.pool).await?;
    assert_eq!(uploads, 1);
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn workspace_capture_reports_only_new_entries() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let directory = tempfile::tempdir()?;
    std::fs::write(directory.path().join("result.txt"), b"first")?;
    let first = capture_workspace(&store, scope, "verify@1", 1, directory.path(), 100, 100).await?;
    assert_eq!(first.len(), 1);
    std::fs::write(directory.path().join("result.txt"), b"second")?;
    let second = capture_workspace(&store, scope, "verify@1", 1, directory.path(), 100, 100).await?;
    assert_eq!(second.len(), 1);
    assert_eq!(store.list_captures(scope).await?, second);
    assert_eq!(store.read(scope, &second[0].hash).await?.as_deref(), Some(b"second".as_slice()));
    let third = capture_workspace(&store, scope, "verify@1", 1, directory.path(), 100, 100).await?;
    assert!(third.is_empty());
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn capture_size_matches_stored_content() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let bytes = b"hello";
    let mut entry = capture(run, &BlobHash::of(bytes));
    entry.size = 999;
    assert!(matches!(store.capture_bytes(scope, &entry, b"other").await, Err(BlobError::InvalidEntry)));
    let mut foreign = entry.clone();
    foreign.run_id = Uuid::new_v4();
    assert!(matches!(store.capture_bytes(scope, &foreign, bytes).await, Err(BlobError::InvalidEntry)));
    assert!(matches!(store.capture_bytes(scope, &entry, bytes).await, Err(BlobError::InvalidEntry)));
    assert!(store.list_captures(scope).await?.is_empty());
    assert_eq!(store.read(scope, &entry.hash).await?, None);
    entry.size = 5;
    assert!(store.capture_bytes(scope, &entry, bytes).await?);
    let entries = store.list_captures(scope).await?;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].size, 5);
    assert_eq!(store.read(scope, &entries[0].hash).await?.as_deref(), Some(bytes.as_slice()));
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn postgres_store_is_idempotent_and_separates_capture_namespaces() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let (run, other) = (Uuid::new_v4(), Uuid::new_v4());
    fixture.register(run).await?;
    fixture.register(other).await?;
    let (run, other) = (fixture.scope(run), fixture.scope(other));
    let hash = store.write(run, b"hello").await?;
    assert_eq!(store.write(run, b"hello").await?, hash);
    assert_eq!(
        store.read(run, &hash).await?.as_deref(),
        Some(b"hello".as_slice())
    );
    assert!(!store.put_capture(run, &hash, b"mismatch").await?);
    assert!(store.put_capture(run, &hash, b"hello").await?);
    assert!(store.put_capture(run, &hash, b"hello").await?);
    assert_eq!(
        store.read_capture(run, &hash).await?.as_deref(),
        Some(b"hello".as_slice())
    );
    assert_eq!(store.read_capture(other, &hash).await?, None);
    store.put_historical(run, &key(), b"legacy").await?;
    store
        .record_capture(run, &capture(run.run_id, &hash))
        .await?;
    assert_eq!(
        store.list_captures(run).await?,
        [capture(run.run_id, &hash)]
    );
    assert_eq!(
        store.list_historical(run).await?,
        [HistoricalEntry {
            key: key(),
            size: 6
        }]
    );
    assert_eq!(
        store.read_historical(run, &key()).await?.as_deref(),
        Some(b"legacy".as_slice())
    );
    store.delete_capture(run, &hash).await?;
    assert_eq!(store.read_capture(run, &hash).await?, None);
    assert_eq!(
        store.read(run, &hash).await?.as_deref(),
        Some(b"hello".as_slice())
    );
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn a_digest_is_readable_only_by_runs_that_stored_or_were_given_it() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let (owner, stranger, child) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for run in [owner, stranger, child] {
        fixture.register(run).await?;
    }
    let (owner, stranger, child) = (
        fixture.scope(owner),
        fixture.scope(stranger),
        fixture.scope(child),
    );
    let hash = store.write(owner, b"secret").await?;
    assert_eq!(store.read(stranger, &hash).await?, None);
    assert!(matches!(
        store
            .record_capture(stranger, &capture(stranger.run_id, &hash))
            .await,
        Err(BlobError::NotOwned)
    ));
    assert!(matches!(
        store.give(stranger, child, &hash).await,
        Err(BlobError::NotOwned)
    ));
    assert_eq!(fixture.rows(stranger.run_id).await?, 0);
    assert_eq!(store.read(child, &hash).await?, None);
    store.give(owner, child, &hash).await?;
    assert_eq!(
        store.read(child, &hash).await?.as_deref(),
        Some(b"secret".as_slice())
    );
    assert_eq!(store.read(stranger, &hash).await?, None);
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn a_foreign_project_cannot_read_or_write_the_runs_blobs() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let hash = store.write(fixture.scope(run), b"secret").await?;
    let foreign = RunScope::new(ORG, OTHER_PROJECT, run);
    assert_eq!(store.read(foreign, &hash).await?, None);
    assert!(matches!(
        store.write(foreign, b"other").await,
        Err(BlobError::RunNotFound)
    ));
    assert!(matches!(store.read_capture(foreign, &hash).await, Ok(None)));
    assert_eq!(
        store
            .read(fixture.scope(run), &hash)
            .await?
            .as_deref(),
        Some(b"secret".as_slice())
    );
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn deleting_runs_removes_only_unshared_content() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let (deleted, kept) = (Uuid::new_v4(), Uuid::new_v4());
    fixture.register(deleted).await?;
    fixture.register(kept).await?;
    let hash = BlobHash::of(b"hello");
    for run in [deleted, kept] {
        let scope = fixture.scope(run);
        store.write(scope, b"hello").await?;
        store.put_capture(scope, &hash, b"hello").await?;
        store
            .put_historical(scope, &key(), b"legacy")
            .await?;
        store
            .record_capture(scope, &capture(run, &hash))
            .await?;
    }
    fixture.delete(deleted).await?;
    assert_eq!(fixture.rows(deleted).await?, 0);
    let content: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_blobs WHERE hash = $1")
            .bind(hash.as_str())
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(content, 1);
    assert_eq!(
        store.read(fixture.scope(deleted), &hash).await?,
        None
    );
    assert_eq!(fixture.rows(kept).await?, 4);
    assert_eq!(
        store
            .read(fixture.scope(kept), &hash)
            .await?
            .as_deref(),
        Some(b"hello".as_slice())
    );
    fixture.delete(kept).await?;
    assert_eq!(store.read(fixture.scope(kept), &hash).await?, None);
    let content: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_blobs WHERE hash = $1")
            .bind(hash.as_str())
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(content, 0);
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn an_upload_to_another_run_recreates_content_after_a_racing_delete() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let (deleted, uploading) = (Uuid::new_v4(), Uuid::new_v4());
    fixture.register(deleted).await?;
    fixture.register(uploading).await?;
    let deleted_scope = fixture.scope(deleted);
    let uploading_scope = fixture.scope(uploading);
    let hash = store.write(deleted_scope, b"shared").await?;
    let mut transaction = fixture.pool.begin().await?;
    delete_for_run(&mut transaction, deleted_scope)
        .await?;
    let upload = tokio::spawn({
        let store = store.clone();
        async move { store.write(uploading_scope, b"shared").await }
    });
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1 FROM pg_stat_activity
                 WHERE datname = current_database()
                   AND wait_event_type = 'Lock'
             )",
        )
        .fetch_one(&fixture.pool)
        .await?;
        if waiting {
            break;
        }
        assert!(!upload.is_finished());
        tokio::task::yield_now().await;
    }
    transaction.commit().await?;
    assert_eq!(upload.await??, hash);
    assert_eq!(fixture.rows(deleted).await?, 0);
    assert_eq!(
        store.read(uploading_scope, &hash).await?.as_deref(),
        Some(b"shared".as_slice())
    );
    let content: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_api_blobs WHERE hash = $1")
            .bind(hash.as_str())
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(content, 1);
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn a_legacy_blank_scope_tombstone_blocks_run_id_reuse() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    sqlx::query("INSERT INTO public.scarlett_api_artifact_deleted_runs (run_id) VALUES ($1)")
        .bind(run)
        .execute(&fixture.pool)
        .await?;
    assert!(matches!(
        store.write(fixture.scope(run), b"late").await,
        Err(BlobError::RunDeleted)
    ));
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn a_rolled_back_deletion_keeps_the_run_and_a_committed_one_refuses_writes() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let hash = store.write(scope, b"hello").await?;
    let mut transaction = fixture.pool.begin().await?;
    delete_for_run(&mut transaction, scope).await?;
    transaction.rollback().await?;
    assert!(store.read(scope, &hash).await?.is_some());
    assert!(store.put_capture(scope, &hash, b"hello").await?);
    fixture.delete(run).await?;
    fixture.delete(run).await?;
    assert!(matches!(
        store.write(scope, b"hello").await,
        Err(BlobError::RunDeleted)
    ));
    assert!(matches!(
        store.put_capture(scope, &hash, b"hello").await,
        Err(BlobError::RunDeleted)
    ));
    assert!(matches!(
        store.put_historical(scope, &key(), b"late").await,
        Err(BlobError::RunDeleted)
    ));
    assert_eq!(fixture.rows(run).await?, 0);
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn an_upload_racing_an_open_deletion_waits_and_leaves_no_orphan() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let store = BlobStore::new(fixture.pool.clone());
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let scope = fixture.scope(run);
    let mut transaction = fixture.pool.begin().await?;
    delete_for_run(&mut transaction, scope).await?;
    let upload = tokio::spawn({
        let store = store.clone();
        async move { store.write(scope, b"hello").await }
    });
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM pg_locks WHERE locktype = 'advisory' AND NOT granted AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(&fixture.pool)
        .await?;
        if waiting {
            break;
        }
        assert!(!upload.is_finished());
        tokio::task::yield_now().await;
    }
    transaction.commit().await?;
    assert!(matches!(upload.await?, Err(BlobError::RunDeleted)));
    assert_eq!(fixture.rows(run).await?, 0);

    for _ in 0..10 {
        let run = Uuid::new_v4();
        fixture.register(run).await?;
        let scope = fixture.scope(run);
        let hash = BlobHash::of(b"race");
        let uploads = (0..4).map(|_| {
            let store = store.clone();
            let hash = hash.clone();
            tokio::spawn(async move {
                let _ = store.write(scope, b"race").await;
                let _ = store.put_capture(scope, &hash, b"race").await;
            })
        });
        let uploads = uploads.collect::<Vec<_>>();
        fixture.delete(run).await?;
        for upload in uploads {
            upload.await?;
        }
        assert_eq!(fixture.rows(run).await?, 0);
    }
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn postgres_migration_survives_reopen_and_reapply() -> Result<(), Box<dyn std::error::Error>> {
    let mut fixture = Fixture::new().await?;
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let hash = BlobStore::new(fixture.pool.clone())
        .write(fixture.scope(run), b"persistent")
        .await?;
    fixture.pool.close().await;
    fixture.pool = Fixture::connect(&fixture.options).await?;
    for migration in [RUNS, BLOBS, CHANGES] {
        sqlx::raw_sql(migration)
            .execute(&fixture.pool)
            .await?;
    }
    assert_eq!(
        BlobStore::new(fixture.pool.clone())
            .read(fixture.scope(run), &hash)
            .await?
            .as_deref(),
        Some(b"persistent".as_slice())
    );
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn run_changes_are_scoped_and_capture_only_once() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let sha = "0123456789abcdef0123456789abcdef01234567";
    super::super::run_changes::record_base(
        &fixture.pool,
        run,
        &super::super::run_changes::BaseCapture::Captured(sha.to_owned()),
    )
    .await?;
    super::super::run_changes::record_base(
        &fixture.pool,
        run,
        &super::super::run_changes::BaseCapture::Unavailable("replacement".to_owned()),
    )
    .await?;
    let stored = super::super::run_changes::get(&fixture.pool, ORG, PROJECT, run)
        .await?.ok_or("missing run changes record")?;
    assert_eq!(stored.base_commit.as_deref(), Some(sha));
    assert_eq!(stored.base_state, super::super::run_changes::ChangeState::Captured);
    assert_eq!(
        super::super::run_changes::get(&fixture.pool, ORG, OTHER_PROJECT, run)
            .await?,
        None
    );
    super::super::run_changes::record_final(
        &fixture.pool,
        run,
        &super::super::run_changes::FinalCapture::Unavailable("workspace gone".to_owned()),
    )
    .await?;
    let stored = super::super::run_changes::get(&fixture.pool, ORG, PROJECT, run)
        .await?.ok_or("missing run changes record")?;
    assert_eq!(stored.final_state, super::super::run_changes::ChangeState::Unavailable);
    assert_eq!(stored.final_sha, None);
    assert_eq!(stored.concluded_at, None);
    fixture.close().await?;
    Ok(())
}

async fn record_captured(
    fixture: &Fixture,
    run: Uuid,
    truncated: bool,
    patch_cut: bool,
    content_unavailable: bool,
    ignored_content_present: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    super::super::run_changes::record_final(
        &fixture.pool,
        run,
        &super::super::run_changes::FinalCapture::Captured {
            sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            diff: BlobHash::of(b"patch"),
            concluded_at: chrono::Utc::now(),
            truncated,
            patch_cut,
            content_unavailable,
            ignored_content_present,
        },
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn run_changes_persist_explicit_capture_coverage() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let ordinary = Uuid::new_v4();
    fixture.register(ordinary).await?;
    record_captured(&fixture, ordinary, false, false, false, false).await?;
    let stored = super::super::run_changes::get(&fixture.pool, ORG, PROJECT, ordinary)
        .await?.ok_or("missing run changes record")?;
    assert_eq!(stored.final_patch_cut, Some(false));
    assert_eq!(stored.final_content_unavailable, Some(false));
    assert_eq!(stored.final_ignored_content_present, Some(false));

    let covered = Uuid::new_v4();
    fixture.register(covered).await?;
    record_captured(&fixture, covered, true, true, true, true).await?;
    let stored = super::super::run_changes::get(&fixture.pool, ORG, PROJECT, covered)
        .await?.ok_or("missing run changes record")?;
    assert!(stored.final_truncated);
    assert_eq!(stored.final_patch_cut, Some(true));
    assert_eq!(stored.final_content_unavailable, Some(true));
    assert_eq!(stored.final_ignored_content_present, Some(true));
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn run_changes_preserve_legacy_null_coverage_and_finalized_capture() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new().await?;
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    record_captured(&fixture, run, true, true, false, true).await?;
    sqlx::query(
        "UPDATE public.scarlett_api_run_changes
         SET final_patch_cut = NULL, final_content_unavailable = NULL,
             final_ignored_content_present = NULL
         WHERE org = $1 AND project_id = $2 AND run_id = $3",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(run)
    .execute(&fixture.pool)
    .await?;
    record_captured(&fixture, run, false, false, true, false).await?;
    let stored = super::super::run_changes::get(&fixture.pool, ORG, PROJECT, run)
        .await?.ok_or("missing run changes record")?;
    assert!(stored.final_truncated);
    assert_eq!(stored.final_patch_cut, None);
    assert_eq!(stored.final_content_unavailable, None);
    assert_eq!(stored.final_ignored_content_present, None);
    fixture.close().await?;
    Ok(())
}

#[tokio::test]
async fn artifact_notices_survive_recreated_sources_and_deduplicate() -> Result<(), Box<dyn std::error::Error>> {
    use crate::api_runs::{EventSource, ItemBody, PgEventSource, Scope, StreamPageRequest};
    use crate::api_runs::stage_checkpoints::Capture;
    use crate::flow::steps::sandbox::stage_finish::{patterns, scan, MAX_FILE_BYTES};
    use crate::flow::store::types::StepKey;
    let fixture = Fixture::new().await?;
    for migration in [
        include_str!("../../../../migrations/0531-api-run-stage-checkpoints.sql"),
        include_str!("../../../../migrations/0538-stage-checkpoint-details.sql"),
        include_str!("../../../../migrations/0549-checkpoint-run-diff.sql"),
        include_str!("../../../../migrations/0545-artifact-size-notices.sql"),
    ] { sqlx::raw_sql(migration).execute(&fixture.pool).await?; }
    let run = Uuid::new_v4();
    fixture.register(run).await?;
    let root = tempfile::tempdir()?;
    let path = root.path().join("bad\nname.dat");
    std::fs::File::create(&path)?.set_len(MAX_FILE_BYTES + 1)?;
    let capture = |stage: i64| -> Result<_, Box<dyn std::error::Error>> {
        let (files, artifact_warning, oversized) = scan(&std::fs::File::open(root.path())?, &patterns(&["*.dat".into()]).ok_or("invalid fixture capture glob")?)?;
        let key = StepKey { run_id: run, execution: 1, firing: stage, attempt: 0 };
        let capture = Capture { org: ORG.into(), project: PROJECT.into(), stage_id: format!("stage{stage}"),
            parent: "parent".into(), sha: "checkpoint".into(), branch: "run".into(),
            diff: Vec::new(), truncated: false, base: "base".into(), run_diff: Vec::new(),
            run_truncated: false, artifact_warning, files, oversized };
        Ok((key, capture))
    };
    let (key1, first) = capture(1)?;
    let (key2, second) = capture(2)?;
    let pool = &fixture.pool;
    let insert = |key, capture: Capture| async move {
        let mut tx = pool.begin().await?;
        capture.record(pool, &mut tx, key).await?;
        tx.commit().await?;
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    tokio::try_join!(insert(key1, first), insert(key2, second))?;
    let scope = Scope::new(ORG, PROJECT)?;
    let source = PgEventSource::new(fixture.pool.clone(), scope.clone());
    let page = source.read_page(StreamPageRequest { run, after: 0, limit: 20 }).await?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.head, 1);
    drop(source);
    std::fs::File::options().write(true).open(&path)?.set_len(MAX_FILE_BYTES + 2)?;
    std::fs::File::create(root.path().join("other.dat"))?.set_len(MAX_FILE_BYTES + 1)?;
    let (key, third) = capture(3)?;
    insert(key, third).await?;
    let source = PgEventSource::new(fixture.pool.clone(), scope);
    let page = source.read_page(StreamPageRequest { run, after: 0, limit: 20 }).await?;
    assert_eq!(page.items.len(), 3);
    assert_eq!(page.head, 3);
    assert_eq!(page.items.iter().map(|item| item.seq).collect::<Vec<_>>(), vec![1, 2, 3]);
    let ItemBody::Record { body, .. } = &page.items[0].body else { return Err("expected artifact warning record".into()); };
    assert_eq!(body["code"], "artifact_size_limit_exceeded");
    assert_eq!(body["level"], "warn");
    assert_eq!(body["message"], "Artifact 'bad\\nname.dat' is 10485761 bytes and exceeds the size limit of 10485760 bytes");
    let mut messages: Vec<_> = page.items[1..].iter().map(|item| {
        let ItemBody::Record { body, .. } = &item.body else { return Err("expected artifact warning record".into()); };
        Ok::<_, Box<dyn std::error::Error>>(body["message"].as_str().ok_or("missing artifact warning message")?)
    }).collect::<Result<_, _>>()?;
    messages.sort_unstable();
    assert_eq!(messages, vec![
        "Artifact 'bad\\nname.dat' is 10485762 bytes and exceeds the size limit of 10485760 bytes",
        "Artifact 'other.dat' is 10485761 bytes and exceeds the size limit of 10485760 bytes",
    ]);
    fixture.close().await?;
    Ok(())
}
