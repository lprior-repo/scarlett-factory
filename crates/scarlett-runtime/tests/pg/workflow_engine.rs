use std::sync::atomic::{AtomicU64, Ordering};

use scarlett_runtime::{
    pg::workflow_run_checkpoints::RunWriteFence,
    workflow::{
        journal::{self, RunKey},
        replay,
    },
};
use serde_json::json;
use tokio::sync::Barrier;

#[path = "support/mod.rs"]
mod support;

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn ids() -> (String, String) {
    let n = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    (format!("workflow-engine-{n}"), format!("run-{n}"))
}

const SCHEMA: &str = r#"
CREATE TABLE public.scarlett_workflow_runs (
 workflow_name text NOT NULL, run_id text NOT NULL, status text NOT NULL, header jsonb NOT NULL,
 "lastSeq" integer NOT NULL, "startStateSeq" integer NOT NULL, "stateShared" boolean NOT NULL,
 "stateSeq" integer NOT NULL, "statePatchCount" integer NOT NULL, "statePatchBytes" integer NOT NULL,
 "stateBytes" integer, "runToken" text NOT NULL, "createdAt" timestamp NOT NULL,
 "updatedAt" timestamp NOT NULL, "createdAtZ" timestamptz, "updatedAtZ" timestamptz,
 PRIMARY KEY (workflow_name, run_id)
);
CREATE TABLE public.scarlett_workflow_run_owners (
 "runId" text PRIMARY KEY NOT NULL, generation bigint NOT NULL, "ownerId" text NOT NULL,
 "leaseExpiresAt" bigint, "updatedAt" bigint NOT NULL
);
CREATE TABLE public.scarlett_workflow_engine_events (
 workflow_name text NOT NULL, run_id text NOT NULL, seq integer NOT NULL,
 digest text NOT NULL, record jsonb NOT NULL, total_bytes bigint NOT NULL,
 PRIMARY KEY (workflow_name, run_id, seq)
);
"#;

async fn seed(pool: &sqlx::PgPool, workflow: &str, run: &str) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO public.scarlett_workflow_runs (workflow_name,run_id,status,header,\"lastSeq\",\"startStateSeq\",\"stateShared\",\"stateSeq\",\"statePatchCount\",\"statePatchBytes\",\"stateBytes\",\"runToken\",\"createdAt\",\"updatedAt\") VALUES ($1,$2,'running','{}',0,0,false,0,0,0,0,'token',now(),now())")
        .bind(workflow).bind(run).execute(pool).await?;
    sqlx::query("INSERT INTO public.scarlett_workflow_run_owners (\"runId\",generation,\"ownerId\",\"leaseExpiresAt\",\"updatedAt\") VALUES ($1,1,'owner-a',9999999999999,0)")
        .bind(run).execute(pool).await?;
    Ok(())
}

fn fence<'a>(run: &'a str, owner: &'a str) -> RunWriteFence<'a> {
    RunWriteFence {
        run_id: run,
        generation: 1,
        owner_id: owner,
    }
}

fn key<'a>(workflow: &'a str, run: &'a str, digest: &'a str) -> RunKey<'a> {
    RunKey {
        workflow,
        run,
        digest,
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn journal_append_read_replay_and_protocol_rejections()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        let (workflow, run) = ids();
        seed(&pool, &workflow, &run).await?;
        let admitted = json!({"type":"admitted","version":"scarlett-v1","graph":[{"type":"sleep","id":"first","duration":0}],"input":{"x":1}});
        let started = json!({"type":"started","index":0});
        let completed = json!({"type":"completed","index":0,"output":{"ok":true}});
        let k = key(&workflow, &run, "digest-a");
        journal::append(&pool, k, fence(&run, "owner-a"), 1, &admitted).await?;
        journal::append(&pool, k, fence(&run, "owner-a"), 2, &started).await?;
        journal::append(&pool, k, fence(&run, "owner-a"), 3, &completed).await?;
        journal::append(&pool, k, fence(&run, "owner-a"), 3, &completed).await?;
        let records = journal::read(&pool, k).await?;
        assert_eq!(records, vec![admitted.clone(), started.clone(), completed.clone()]);
        assert_eq!(replay::inspect(&records)?, json!({"status":"success","completed":1,"nextIndex":null,"result":{"ok":true}}));

        let duplicate = journal::append(&pool, k, fence(&run, "owner-a"), 3, &json!({"type":"completed","index":0,"output":{"ok":false}})).await;
        assert!(duplicate.expect_err("conflicting duplicate").to_string().contains("duplicate conflicts"));
        let gap = journal::append(&pool, k, fence(&run, "owner-a"), 5, &json!({"type":"started","index":0})).await;
        assert!(gap.expect_err("sequence gap").to_string().contains("sequence gap"));
        let stale = journal::append(&pool, k, fence(&run, "owner-b"), 3, &json!({"type":"started","index":0})).await;
        assert!(stale.expect_err("stale owner").to_string().contains("lease fence rejected"));
        let wrong_digest = journal::append(&pool, key(&workflow, &run, "digest-b"), fence(&run, "owner-a"), 4, &json!({"type":"started","index":0})).await;
        assert!(wrong_digest.expect_err("wrong digest").to_string().contains("digest"));
        journal::append(&pool, k, fence(&run, "owner-a"), 4, &json!({"type":"started","index":0})).await?;

        sqlx::query("UPDATE public.scarlett_workflow_engine_events SET digest='digest-b' WHERE workflow_name=$1 AND run_id=$2 AND seq=2")
            .bind(&workflow).bind(&run).execute(&pool).await?;
        let mismatch = journal::read(&pool, k).await;
        assert!(mismatch.expect_err("digest mismatch").to_string().contains("digest mismatch"));
        sqlx::query("UPDATE public.scarlett_workflow_engine_events SET digest='digest-a' WHERE workflow_name=$1 AND run_id=$2 AND seq=2")
            .bind(&workflow)
            .bind(&run)
            .execute(&pool)
            .await?;
        sqlx::query("UPDATE public.scarlett_workflow_run_owners SET \"leaseExpiresAt\" = 1 WHERE \"runId\" = $1 AND generation = 1 AND \"ownerId\" = 'owner-a'")
            .bind(&run)
            .execute(&pool)
            .await?;
        let duplicate_expired = journal::append(&pool, k, fence(&run, "owner-a"), 1, &admitted).await;
        assert!(duplicate_expired.expect_err("expired duplicate").to_string().contains("lease fence rejected"));
        assert_eq!(journal::read(&pool, k).await?, vec![admitted.clone(), started.clone(), completed.clone(), json!({"type":"started","index":0})]);
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn journal_rejects_missing_run_and_missing_sequence() -> Result<(), Box<dyn std::error::Error>>
{
    support::with_scratch_database(SCHEMA, |pool| async move {
        let (workflow, run) = ids();
        let k = key(&workflow, &run, "digest-a");
        let missing = journal::append(
            &pool,
            k,
            fence(&run, "owner-a"),
            1,
            &json!({"type":"admitted","version":"scarlett-v1","graph":[]}),
        )
        .await;
        assert!(missing.is_err());
        seed(&pool, &workflow, &run).await?;
        let gap = journal::append(
            &pool,
            k,
            fence(&run, "owner-a"),
            2,
            &json!({"type":"started","index":0}),
        )
        .await;
        assert!(
            gap.expect_err("missing first sequence")
                .to_string()
                .contains("start at 1")
        );
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn journal_serializes_two_writers_and_preserves_order()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        let (workflow, run) = ids();
        seed(&pool, &workflow, &run).await?;
        let admitted = json!({"type":"admitted","version":"scarlett-v1","graph":[{"type":"sleep","id":"first","duration":0}],"input":{"x":1}});
        let k = key(&workflow, &run, "digest-a");
        let barrier = std::sync::Arc::new(Barrier::new(2));
        let writers = (0..2).map(|_| {
            let pool = pool.clone(); let barrier = barrier.clone(); let workflow = workflow.clone(); let run = run.clone(); let admitted = admitted.clone();
            tokio::spawn(async move { barrier.wait().await; journal::append(&pool, key(&workflow, &run, "digest-a"), fence(&run, "owner-a"), 1, &admitted).await })
        });
        let mut writers = writers.collect::<Vec<_>>();
        let first = writers.pop().unwrap().await?;
        let second = writers.pop().unwrap().await?;
        assert!(first.is_ok());
        assert!(second.is_ok());
        let records = journal::read(&pool, k).await?;
        assert_eq!(records, vec![admitted.clone()]);

        let barrier = std::sync::Arc::new(Barrier::new(2));
        let left_record = json!({"type":"started","index":0});
        let right_record = json!({"type":"failed","index":0,"error":{"message":"boom"}});
        let left = {
            let pool = pool.clone(); let barrier = barrier.clone(); let workflow = workflow.clone(); let run = run.clone(); let record = left_record.clone();
            tokio::spawn(async move { barrier.wait().await; journal::append(&pool, key(&workflow, &run, "digest-a"), fence(&run, "owner-a"), 2, &record).await })
        };
        let right = {
            let pool = pool.clone(); let barrier = barrier.clone(); let workflow = workflow.clone(); let run = run.clone(); let record = right_record.clone();
            tokio::spawn(async move { barrier.wait().await; journal::append(&pool, key(&workflow, &run, "digest-a"), fence(&run, "owner-a"), 2, &record).await })
        };
        let (left, right) = tokio::join!(left, right);
        let left = left?;
        let right = right?;
        assert_eq!(left.is_ok() as u8 + right.is_ok() as u8, 1);
        assert_eq!(left.is_err() as u8 + right.is_err() as u8, 1);
        let records = journal::read(&pool, k).await?;
        assert_eq!(records.len(), 2);
        assert!(records[1] == left_record || records[1] == right_record);
        assert_eq!(records[0]["input"], json!({"x":1}));
        assert_eq!(records[0]["graph"], admitted["graph"]);
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn journal_append_tx_rolls_back_without_visible_rows()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(SCHEMA, |pool| async move {
        let (workflow, run) = ids();
        seed(&pool, &workflow, &run).await?;
        let k = key(&workflow, &run, "digest-a");
        let admitted = json!({"type":"admitted","version":"scarlett-v1","graph":[{"type":"sleep","id":"first","duration":0}],"input":{"x":1}});
        journal::append(&pool, k, fence(&run, "owner-a"), 1, &admitted).await?;
        let mut tx = pool.begin().await?;
        let invalid = journal::append_tx(&mut tx, k, fence(&run, "owner-a"), 3, &json!({"type":"started","index":0})).await;
        assert!(invalid.is_err());
        tx.rollback().await?;
        assert_eq!(journal::read(&pool, k).await?, vec![admitted]);
        Ok(())
    }).await
}
