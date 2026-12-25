//! One card through `implement.dot` with real parts: a crate on disk, Cargo in
//! the build sandbox, and Postgres. Only the models are scripted.

use std::{error::Error, path::PathBuf, sync::Arc};

use async_trait::async_trait;
use scarlett_runtime::{
    pg::workflow_store::PgRunStore,
    sandbox::AllowedRoots,
    turn::{sandbox_tool_runner::SandboxToolRunner, workflow_check},
};
use scarlett_workflow::{
    Ask, Check, Controls, InterviewReply, InterviewRequest, Interviewer, NoFiles, Reply, Report,
    StepError, Worker, Workflow, Workflows,
};
use tempfile::TempDir;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const SCHEMA: &str = concat!(
    "CREATE SCHEMA scarlett;",
    include_str!("../../src/pg/workflow_store.sql")
);
const IMPLEMENT: &str = include_str!("../../../scarlett-workflow/workflows/implement.dot");

fn source(body: &str) -> String {
    format!(
        "pub fn double(n: i32) -> i32 {{\n    {body}\n}}\n\n#[test]\nfn doubles() {{\n    assert_eq!(double(4), 8);\n}}\n"
    )
}

fn tiny_crate(
    worktree: &TempDir,
    temp: &TempDir,
    body: &str,
) -> Result<(PathBuf, SandboxToolRunner), Box<dyn Error>> {
    let crate_dir = worktree.path().canonicalize()?;
    let package = "name = \"tiny\"\nversion = \"0.1.0\"\n";
    let lock = format!("version = 4\n\n[[package]]\n{package}");
    let manifest = format!("[package]\n{package}edition = \"2024\"\n");
    std::fs::create_dir(crate_dir.join("src"))?;
    for (file, text) in [
        ("src/lib.rs", source(body)),
        ("Cargo.toml", manifest),
        ("Cargo.lock", lock),
    ] {
        std::fs::write(crate_dir.join(file), text)?;
    }
    let roots = AllowedRoots {
        worktree: crate_dir.clone(),
        temp: temp.path().canonicalize()?,
    };
    let runner = SandboxToolRunner::new_with_cancel(roots, Arc::default())?;
    Ok((crate_dir, runner))
}

/// The local model breaks the build, its repair is wrong, and Luna is right.
struct Bench {
    crate_dir: PathBuf,
    runner: Mutex<SandboxToolRunner>,
    asks: Mutex<Vec<Ask>>,
    /// Stops the server after this step's work, as a crash would.
    crash_after: &'static str,
    crash: CancellationToken,
}

#[async_trait]
impl Worker for Bench {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError> {
        let body = match ask.node.as_str() {
            "local" => "n * two",
            "repair" => "n + 2",
            _ => "n * 2",
        };
        let mut asks = self.asks.lock().await;
        if !asks.iter().any(|known| known.key == ask.key) {
            std::fs::write(self.crate_dir.join("src/lib.rs"), source(body))
                .map_err(|error| StepError::failed("io", error.to_string()))?;
            let crash = ask.node == self.crash_after;
            asks.push(ask);
            drop(asks);
            if crash {
                self.crash.cancel();
                std::future::pending::<()>().await;
            }
        }
        Ok(Reply {
            text: "done".into(),
            files: vec!["src/lib.rs".into()],
        })
    }

    async fn check(&self, _: &str, check: Check) -> Result<Report, StepError> {
        workflow_check::run(&mut *self.runner.lock().await, &check).await
    }
}

#[async_trait]
impl Interviewer for Bench {
    async fn reply(&self, _: InterviewRequest, _: CancellationToken) -> InterviewReply {
        InterviewReply::Cancelled
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires disposable local PostgreSQL, SCARLETT_CARGO, SCARLETT_RUSTC and bubblewrap"]
async fn a_card_is_built_tested_escalated_and_survives_a_crash() -> Result<(), Box<dyn Error>> {
    super::support::with_scratch_database(SCHEMA, async |pool| {
        let (worktree, temp) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let (crate_dir, runner) = tiny_crate(&worktree, &temp, "todo!()")?;
        let crash = CancellationToken::new();
        let bench = Arc::new(Bench {
            crate_dir: crate_dir.clone(),
            runner: Mutex::new(runner),
            asks: Mutex::default(),
            crash_after: "repair",
            crash: crash.clone(),
        });
        let server = || Workflows {
            store: Arc::new(PgRunStore::new(pool.clone())),
            worker: bench.clone(),
            people: bench.clone(),
        };
        let inputs = [("card", "Double a number"), ("package", "tiny")];
        let workflow = Workflow::read("implement.dot", IMPLEMENT, &NoFiles, &inputs)
            .map_err(|why| why.join("\n"))?;
        let controls = Controls::default();

        let first = server();
        tokio::select! {
            run = first.run("card", &workflow, &controls) => panic!("no crash: {run:?}"),
            () = crash.cancelled() => {}
        }
        drop(first);
        let run = server().run("card", &workflow, &controls).await?;

        assert_eq!(run.status.to_string(), "success", "{run:?}");
        let asks = bench.asks.lock().await;
        let models: Vec<_> = asks.iter().filter_map(|ask| ask.model.as_deref()).collect();
        assert_eq!(models, ["local-coder", "local-coder", "gpt-6-luna"]);
        assert!(
            asks[1].prompt.contains("cannot find value `two`"),
            "{}",
            asks[1].prompt
        );
        assert!(asks[2].prompt.contains("left: 6"), "{}", asks[2].prompt);
        assert_eq!(
            std::fs::read_to_string(crate_dir.join("src/lib.rs"))?,
            source("n * 2")
        );
        Ok(())
    })
    .await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_CARGO, SCARLETT_RUSTC and bubblewrap"]
async fn a_filter_that_matches_no_test_is_not_a_pass() -> Result<(), Box<dyn Error>> {
    let (worktree, temp) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let (_, mut runner) = tiny_crate(&worktree, &temp, "n * 2")?;
    for (filter, passed) in [
        (None, true),
        (Some("doubles"), true),
        (Some("absent"), false),
    ] {
        let check = Check::CargoTest {
            package: "tiny".into(),
            filter: filter.map(str::to_owned),
        };
        let report = workflow_check::run(&mut runner, &check).await?;
        assert_eq!(report.passed, passed, "{filter:?}: {}", report.output);
    }
    Ok(())
}
