use super::*;
use crate::api_runs::blobs::{BlobHash, BlobStore, RunScope};
use crate::flow::store::types::StepKey;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::os::unix::fs::PermissionsExt;

#[tokio::test]
#[ignore = "requires SCARLETT_PG_TEST_URL and the confined git helper"]
async fn checkpoint_history_retains_parent_and_base_diffs() {
    let options: PgConnectOptions = std::env::var("SCARLETT_PG_TEST_URL").unwrap().parse().unwrap();
    let admin = PgPoolOptions::new().max_connections(1).connect_with(options.clone()).await.unwrap();
    let name = format!("checkpoint_ranges_{}", Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}")).execute(&admin).await.unwrap();
    let pool = PgPoolOptions::new().connect_with(options.database(&name)).await.unwrap();
    crate::flow::store::schema::install(&pool).await.unwrap();
    for sql in [include_str!("../../../../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../../../../migrations/0255-api-run-changes.sql"),
        include_str!("../../../../../../migrations/0486-fb07-capture-coverage.sql")] {
        sqlx::raw_sql(sql).execute(&pool).await.unwrap();
    }
    let run = Uuid::new_v4();
    sqlx::query("INSERT INTO flow.graph (digest,source,body) VALUES ($1,'',$1)")
        .bind([0_u8; 32].as_slice()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO flow.shard (shard,slot,engine_version) VALUES (0,0,1)")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO flow.run (run_id,shard,project_id,start_key,graph_digest,engine_version) VALUES ($1,0,'project',$2,$3,1)")
        .bind(run).bind(run.to_string()).bind([0_u8; 32].as_slice()).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO public.scarlett_api_runs (org,project_id,run_id,request_digest,title) VALUES ('org','project',$1,$2,'run')")
        .bind(run).bind([0_u8; 32].as_slice()).execute(&pool).await.unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    git_materializer::initialize_empty(root.path()).await.unwrap();
    let base = safe_git::head(root.path()).await.unwrap().unwrap();
    sqlx::query("INSERT INTO public.scarlett_api_run_changes (org,project_id,run_id,base_commit,base_state) VALUES ('org','project',$1,$2,'captured')")
        .bind(run).bind(&base).execute(&pool).await.unwrap();
    let pinned = File::open(root.path()).unwrap();
    for (firing, filename) in [(1_i64, "first.txt"), (2, "second.txt")] {
        sqlx::query("INSERT INTO flow.step (run_id,execution,firing,attempt,shard,queue,repeat,body,state,claim_no,claim_until) VALUES ($1,0,$2,1,0,'cpu','safe',$3,'running',1,clock_timestamp() + interval '5 minutes')")
            .bind(run).bind(firing).bind(b"{}".as_slice()).execute(&pool).await.unwrap();
        std::fs::write(root.path().join(filename), filename).unwrap();
        let key = StepKey { run_id: run, execution: 0, firing, attempt: 1 };
        let workspace = RunWorkspace::load(&pool, run).await.unwrap().unwrap();
        let captured = workspace.capture(&pool, root.path(), &pinned, format!("stage-{firing}@1"), key, 1, None, "success", &std::collections::BTreeMap::new()).await.unwrap();
        let mut tx = pool.begin().await.unwrap();
        captured.record(&pool, &mut tx, key).await.unwrap();
        tx.commit().await.unwrap();
    }
    let scope = crate::api_runs::Scope::new("org", "project").unwrap();
    let checkpoints = crate::api_runs::stage_checkpoints::list(&pool, &scope, run).await.unwrap();
    assert_eq!(checkpoints.len(), 2);
    assert_eq!(checkpoints[1].parent_sha.as_deref(), Some(checkpoints[0].checkpoint_sha.as_str()));
    assert_eq!(checkpoints[1].base_sha.as_deref(), Some(base.as_str()));
    let store = BlobStore::new(pool.clone());
    let owned = RunScope::new("org", "project", run);
    let stage: BlobHash = checkpoints[1].diff_hash.as_ref().unwrap().parse().unwrap();
    let overall: BlobHash = checkpoints[1].run_diff_hash.as_ref().unwrap().parse().unwrap();
    let stage = String::from_utf8(store.read(owned, &stage).await.unwrap().unwrap()).unwrap();
    let overall = String::from_utf8(store.read(owned, &overall).await.unwrap().unwrap()).unwrap();
    assert!(stage.contains("second.txt") && !stage.contains("first.txt"));
    assert!(overall.contains("first.txt") && overall.contains("second.txt"));
    pool.close().await;
    sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)")).execute(&admin).await.unwrap();
    admin.close().await;
}
