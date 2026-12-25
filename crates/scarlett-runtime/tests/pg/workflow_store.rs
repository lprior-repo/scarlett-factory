use std::{error::Error, sync::Arc, time::Duration};

use async_trait::async_trait;
use scarlett_runtime::pg::workflow_store::PgRunStore;
use scarlett_workflow::{
    Ask, Check, Controls, InterviewReply, InterviewRequest, Interviewer, NoFiles, Reply, Report,
    StepError, Worker, Workflow, Workflows,
};
use sqlx::PgPool;
use store::{Access, LogId, OwnerId, RunKey, RunStore, StoreError};
use tokio::{sync::Mutex, task::JoinSet};
use tokio_util::sync::CancellationToken;

use testkit::run_store::{conformance, record};

const SCHEMA: &str = concat!(
    "CREATE SCHEMA scarlett;",
    include_str!("../../src/pg/workflow_store.sql")
);
const IMPLEMENT: &str = include_str!("../../../scarlett-workflow/workflows/implement.dot");

type TestResult = Result<(), Box<dyn Error>>;

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn the_postgres_store_keeps_petris_contract() -> TestResult {
    super::support::with_scratch_database(SCHEMA, async |pool| {
        // Every check names its own run, so one store serves them all.
        let store: Arc<dyn RunStore> = Arc::new(PgRunStore::new(pool));
        conformance(|| store.clone()).await;
        Ok(())
    })
    .await
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_writer_that_lost_its_connection_cannot_write_again() -> TestResult {
    super::support::with_scratch_database(SCHEMA, async |pool| {
        let key = RunKey::new("run");
        let owner = |name: &str| OwnerId::new(name.to_owned());
        // Two stores stand for two servers.
        let (first, second) = (PgRunStore::new(pool.clone()), PgRunStore::new(pool.clone()));
        let old = first
            .open(&key, Access::Create { owner: owner("a") })
            .await?;
        old.append(&LogId::Coordinator, &[record(0, "one")]).await?;
        let refused = second.open(&key, Access::Write { owner: owner("b") }).await;
        assert!(matches!(&refused, Err(StoreError::Leased { owner, .. }) if owner.as_str() == "a"));
        assert_eq!(kill_writers(&pool).await?, 1);
        let new = second
            .open(&key, Access::Write { owner: owner("b") })
            .await?;
        assert!(
            old.append(&LogId::Coordinator, &[record(1, "late")])
                .await
                .is_err()
        );
        new.append(&LogId::Coordinator, &[record(1, "two")]).await?;
        assert_eq!(
            old.read(&LogId::Coordinator).await?,
            [record(0, "one"), record(1, "two")]
        );
        Ok(())
    })
    .await
}

async fn kill_writers(pool: &PgPool) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(pg_terminate_backend(pid)) FROM pg_locks
         WHERE locktype = 'advisory' AND granted
           AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
    )
    .fetch_one(pool)
    .await
}

/// Passes tests once Luna has worked, and drops the database connection the
/// first time a given step is asked.
struct Unlucky {
    pool: PgPool,
    dies_at: &'static str,
    asked: Mutex<Vec<String>>,
}

#[async_trait]
impl Worker for Unlucky {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        let mut asked = self.asked.lock().await;
        let again = asked.contains(&ask.key);
        if ask.node == self.dies_at && !again {
            kill_writers(&self.pool)
                .await
                .map_err(|error| StepError::failed("test", error.to_string()))?;
        }
        if !again {
            asked.push(ask.key);
        }
        Ok(Reply {
            text: ask.node,
            files: Vec::new(),
        })
    }

    async fn check(&self, _: &str, _: Check) -> Result<Report, StepError> {
        let passed = self.asked.lock().await.len() == 3;
        Ok(Report {
            passed,
            output: "1e300 and 0.1 \u{0} \u{1f600}".into(),
        })
    }
}

#[async_trait]
impl Interviewer for Unlucky {
    async fn reply(&self, _: InterviewRequest, _: CancellationToken) -> InterviewReply {
        InterviewReply::Cancelled
    }
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn a_run_survives_losing_its_database_connection() -> TestResult {
    super::support::with_scratch_database(SCHEMA, async |pool| {
        let inputs = [("card", "Add a limit"), ("package", "scarlett-core")];
        let workflow = Workflow::read("implement.dot", IMPLEMENT, &NoFiles, &inputs)
            .map_err(|why| why.join("\n"))?;
        let controls = Controls::default();
        for step in ["local", "repair", "luna"] {
            let worker = Arc::new(Unlucky {
                pool: pool.clone(),
                dies_at: step,
                asked: Mutex::default(),
            });
            let server = || Workflows {
                store: Arc::new(PgRunStore::new(pool.clone())),
                worker: worker.clone(),
                people: worker.clone(),
            };
            assert!(server().run(step, &workflow, &controls).await.is_err());
            let run = server().run(step, &workflow, &controls).await?;
            assert_eq!(
                run.steps,
                [
                    "start",
                    "local",
                    "test_local",
                    "repair",
                    "test_repair",
                    "luna",
                    "test_luna",
                    "exit"
                ]
            );
            assert_eq!(
                worker.asked.lock().await.len(),
                3,
                "{step} was paid for twice"
            );
            assert_eq!(server().run(step, &workflow, &controls).await?, run);
        }
        Ok(())
    })
    .await
}

/// Counts every call it is paid for, and takes a moment over each.
struct Counting(Mutex<Vec<String>>);

#[async_trait]
impl Worker for Counting {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        self.0.lock().await.push(ask.key);
        tokio::time::sleep(Duration::from_millis(40)).await;
        Ok(Reply {
            text: "y".repeat(150_000),
            files: Vec::new(),
        })
    }

    async fn check(&self, _: &str, _: Check) -> Result<Report, StepError> {
        unreachable!("no check here")
    }
}

#[async_trait]
impl Interviewer for Counting {
    async fn reply(&self, _: InterviewRequest, _: CancellationToken) -> InterviewReply {
        InterviewReply::Cancelled
    }
}

/// Eight servers start the same run at once, and eight more runs share the
/// database. One server does the work and the rest are turned away.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires disposable local PostgreSQL"]
async fn servers_racing_for_one_run_never_do_its_work_twice() -> TestResult {
    super::support::with_scratch_database(SCHEMA, async |pool| {
        let text = r#"digraph T { start [shape=Mdiamond]; exit [shape=Msquare]
            both [shape=component]; join [shape=tripleoctagon]; first [prompt="first"]
            a [prompt="a"]; b [prompt="b"]; last [prompt="last"]
            start -> first -> both; both -> a -> join; both -> b -> join; join -> last -> exit }"#;
        let workflow =
            Workflow::read("race.dot", text, &NoFiles, &[]).map_err(|why| why.join("\n"))?;
        let worker = Arc::new(Counting(Mutex::default()));
        let mut servers = JoinSet::new();
        for server in 0..16 {
            let run = if server < 8 {
                "shared".to_owned()
            } else {
                format!("own-{server}")
            };
            let workflow = workflow.clone();
            let workflows = Workflows {
                store: Arc::new(PgRunStore::new(pool.clone())),
                worker: worker.clone(),
                people: worker.clone(),
            };
            servers.spawn(async move {
                let mut turned_away = 0;
                loop {
                    match workflows.run(&run, &workflow, &Controls::default()).await {
                        Ok(done) => return (done, turned_away),
                        Err(error) => {
                            turned_away += 1;
                            assert!(turned_away < 200, "{run}: {error}");
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    }
                }
            });
        }
        let mut turned_away = 0;
        while let Some(server) = servers.join_next().await {
            let (done, times) = server?;
            turned_away += times;
            assert_eq!(done.steps.last().map(String::as_str), Some("exit"));
        }
        assert!(turned_away > 0, "the servers never met");
        let mut calls = worker.0.lock().await.clone();
        let paid = calls.len();
        calls.sort_unstable();
        calls.dedup();
        assert_eq!(calls.len(), 9 * 4, "nine runs of four calls");
        assert_eq!(paid, calls.len(), "a call was paid for twice");
        Ok(())
    })
    .await
}
