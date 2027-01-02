use std::time::Duration;

use super::{Checkout, VerificationRequest, near_miss};
use crate::run_start::checkout::{Mapping, PublicationLease, provision_workspace};
use sqlx::postgres::PgConnectOptions;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn holdout_rejection_files_one_scoped_defect_with_clause_evidence() -> Result<(), Box<dyn std::error::Error>> {
    let options: PgConnectOptions = std::env::var("SCARLETT_PG_TEST_URL")?.parse()?;
    assert_eq!(std::env::var("SCARLETT_TEST_DISPOSABLE_DB")?, "yes");
    assert!(matches!(options.get_host(), "127.0.0.1" | "localhost" | "::1"));
    assert_ne!(options.get_port(), 5432);
    assert_ne!(options.get_port(), 54341);
    let pool = sqlx::PgPool::connect_with(options).await?;
    let project = uuid::Uuid::new_v4().to_string();
    let task = uuid::Uuid::new_v4().to_string();
    let binding = uuid::Uuid::new_v4().to_string();
    let card = uuid::Uuid::new_v4().to_string();
    let work = uuid::Uuid::new_v4().to_string();
    let owner = "holdout-worker";
    sqlx::raw_sql(include_str!("../../../../../../migrations/verification-rejections.sql")).execute(&pool).await?;
    sqlx::raw_sql(include_str!("../../../../../../migrations/0512-verification-holdout-misses.sql")).execute(&pool).await?;
    sqlx::raw_sql(include_str!("../../../../../../migrations/0577-contract-holdout-evidence.sql")).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_work_items(id,org_id,factory_project_id,title,created_at,updated_at) VALUES ($1::uuid,'org',$2,'Parent',now(),now())").bind(&work).bind(&project).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_board_items(id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,created_by,created_at,updated_at) VALUES($1::uuid,'org',$2,$3,'holdout-fixture','[]','[]','{}','test',now(),now())").bind(&card).bind(&project).bind(&work).execute(&pool).await?;
    sqlx::query("INSERT INTO board_phases(id,org_id,factory_project_id,board_key,phase_key,position,name,kind) VALUES(gen_random_uuid(),'org',$1,'holdout-fixture','inbox',0,'Inbox','resting')").bind(&project).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_run_bindings(id,org_id,factory_project_id,work_item_id,role,thread_id,resource_id,session_id,branch,status,created_at) VALUES($1::uuid,'org',$2,$3,'work','thread','resource','session','branch','active',now())").bind(&binding).bind(&project).bind(&card).execute(&pool).await?;
    sqlx::query("INSERT INTO factory_pending_starts(id,org_id,factory_project_id,binding_id,kickoff_key,status,attempts,claim_generation,available_at,lease_owner,lease_expires_at,created_at,updated_at) VALUES($1::uuid,'org',$2,$3,$1,'leased',1,1,now(),$4,now()+interval '1 minute',now(),now())").bind(&task).bind(&project).bind(&binding).bind(owner).execute(&pool).await?;
    let root = tempfile::tempdir()?;
    let seed = root.path().join("seed");
    let temp = root.path().join("temp");
    std::fs::create_dir(&seed)?;
    std::fs::create_dir(&temp)?;
    let git = crate::run_start::checkout::Git::new(root.path(), &seed)?;
    git.local(&["init", "-q", "--initial-branch=main"])?;
    git.local(&["config", "user.name", "Fixture"])?;
    git.local(&["config", "user.email", "fixture@example.invalid"])?;
    std::fs::write(seed.join("file"), "fixture")?;
    git.local(&["add", "--all"])?;
    git.local(&["commit", "-qm", "initial"])?;
    let base = git.local(&["rev-parse", "HEAD"])?;
    let mapping = Mapping { org_id:"org".into(), factory_project_id:project.clone(), project_repository_id:None, mirror_path:Some(seed), remote_url:None, token_env:None, publish_branch:None, revision:base.clone(), toolchain:None, unattended:false, base_branch:None };
    let lease = PublicationLease { task_id:task.clone(), generation:1, worker_id:owner.into(), worker_principal:owner.into(), pool:pool.clone() };
    let checkout: Checkout = provision_workspace(mapping, temp, None, Some(lease))?;
    let request = VerificationRequest { request_id:uuid::Uuid::new_v4().simple().to_string(), tree:"a".repeat(40), base, package:"fixture".into(), passed:1, artifact_id:"b".repeat(64), contract_test:None, task_id:task, generation:1, worker_id:owner.into(), repository:"fixture".into(), branch:"scarlett/fixture".into(), expires:chrono::Utc::now().timestamp()+60 };
    let mut request = request;
    let digest = "c".repeat(64);
    let clause = format!("contract:{digest}");
    request.contract_test = Some(digest);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    assert!(near_miss::record(&checkout, &request, &format!("contract:{}", "d".repeat(64)), deadline).await.is_err());
    for _ in 0..2 {
        near_miss::record(&checkout, &request, &clause, deadline).await?;
    }
    let rows: Vec<(String,String,String)> = sqlx::query_as("SELECT metadata->>'flowItem',metadata->>'discoveryKind',metadata->>'evidence' FROM factory_board_items WHERE org_id='org' AND factory_project_id=$1 AND parent_board_item_id=$2")
        .bind(&project).bind(&card).fetch_all(&pool).await?;
    assert_eq!(rows, vec![("defect".into(), "holdout_failure".into(), clause)]);
    Ok(())
}
