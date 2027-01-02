use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{
        Worker,
        sandbox::Judge,
        workspace::{Capabilities, Workspaces},
    },
    store::{codec, projects, types::StepKey},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use uuid::Uuid;

use super::verifier::Verifier;

pub struct Candidate {
    pub commit: &'static str,
    pub tree: &'static str,
    pub digest: &'static str,
}

pub type Test = Result<(), Box<dyn std::error::Error>>;
pub const SOURCE: &str = include_str!("flow.yaml");
pub const BASE: &str = "516a9d110fb7c3eea483cb05ece7ab886d1a0de7";
pub const SPEC: &str = "462daea90f0514538f22d24541fbff5b36763d5297a497f33a2471922080a7a9";
pub const FIRST: Candidate = Candidate {
    commit: "77a685d093652e8cbdfd35f2e6fb0b6345a7801e",
    tree: "05592da02189692600fc65350b8795c83ca559e9",
    digest: "11e7001e3b20b549c1de497a76433c79075f62f8b4653ab9b6ea9da8714db0c1",
};
pub const REPAIRED: Candidate = Candidate {
    commit: "827421b250aa459849eb6a28c1c88da70deb86fd",
    tree: "258706449184a69a11e5d492d63380ce434e0d66",
    digest: "f1b91302ea0d1eccc71051282aa927efca77ca1637782f9b7482e1199197a0c7",
};
const MACHINE: &str = "change-a";
const SPEC_TEXT: &str = "calc.sh add A B prints the sum of A and B\n";
const CHECK: &str = "test \"$(sh calc.sh add 2 3)\" = 5 || exit 1\n\
                     test \"$(sh calc.sh add 10 -4)\" = 6 || exit 1\n\
                     echo 2 checks passed\n";

pub struct Origin {
    pub dir: tempfile::TempDir,
    pub base: String,
}

pub fn git(repo: &Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "seed")
        .env("GIT_AUTHOR_EMAIL", "seed@example.invalid")
        .env("GIT_AUTHOR_DATE", "2029-12-31T00:00:00+0000")
        .env("GIT_COMMITTER_NAME", "seed")
        .env("GIT_COMMITTER_EMAIL", "seed@example.invalid")
        .env("GIT_COMMITTER_DATE", "2029-12-31T00:00:00+0000")
        .output()?;
    if !output.status.success() {
        return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

pub fn spec_digest() -> String {
    format!("{:x}", Sha256::digest(SPEC_TEXT.as_bytes()))
}

pub fn trail(outcomes: &[Value]) -> Vec<String> {
    outcomes.iter().map(|o| format!("{}@{}", o["node"].as_str().unwrap_or("?"), o["generation"])).collect()
}

pub fn variant(from: &str, to: &str) -> String {
    assert!(SOURCE.contains(from), "definition no longer contains {from:?}");
    SOURCE.replacen(from, to, 1)
}

impl Origin {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path().canonicalize()?;
        git(&repo, &["init", "-q", "-b", "main"])?;
        std::fs::write(repo.join("SPEC.md"), SPEC_TEXT)?;
        std::fs::write(repo.join("check.sh"), CHECK)?;
        git(&repo, &["add", "."])?;
        git(&repo, &["commit", "-q", "-m", "base"])?;
        let base = git(&repo, &["rev-parse", "HEAD"])?;
        Ok(Self { dir, base })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub node: String,
    pub head: String,
    pub tree: String,
    pub dirty: bool,
    pub refs: Vec<String>,
    pub remotes: String,
}

pub struct Rig {
    pub pool: PgPool,
    pub project: String,
    pub run: Uuid,
    pub origin: Origin,
    owner: Owner<StandardPolicy>,
    spaces: Workspaces,
    worker: Worker,
    answered: BTreeSet<(i32, i64, i32)>,
    pub asked: Vec<(String, Value)>,
    pub snapshots: Vec<Snapshot>,
    source: String,
    _root: tempfile::TempDir,
    _verifier: Verifier,
}

impl Rig {
    pub async fn start(pool: &PgPool, source: &str, verifier: Verifier) -> Result<Self, Box<dyn std::error::Error>> {
        owner::install(pool).await?;
        let origin = Origin::new()?;
        let project = format!("verified-change-{}", Uuid::new_v4());
        let context = json!({"params": {"base": origin.base}});
        let run = owner::start_yaml(pool, &project, "change", source, context).await?;
        let shard: i16 = sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?;
        let mut owner = Owner::new(pool.to_owned(), "change-owner".into(), "scheduler".into(), StandardPolicy::default());
        assert!(owner.claim(shard).await?);
        let root = tempfile::tempdir()?;
        let source_dir = origin.dir.path().canonicalize()?;
        let spaces = Workspaces::new(pool.to_owned(), MACHINE.into(), "spaces".into(), root.path().canonicalize()?, Some(source_dir))
            .await?
            .with_capabilities(Capabilities { model: false, judge: true });
        spaces.heartbeat().await?;
        let judge = Judge::new(&verifier.binary, origin.base.clone(), &verifier.assets, None, Some(120))?;
        let worker = Worker {
            pool: pool.to_owned(),
            machine: MACHINE.into(),
            owner: "change-worker".into(),
            model: None,
            judge: Some(judge),
            publish: None,
            remote: None,
        };
        Ok(Self {
            pool: pool.to_owned(),
            project,
            run,
            origin,
            owner,
            spaces,
            worker,
            answered: BTreeSet::new(),
            asked: Vec::new(),
            snapshots: Vec::new(),
            source: source.to_owned(),
            _root: root,
            _verifier: verifier,
        })
    }

    pub async fn drive(&mut self, answer: impl FnMut(&str, &Value) -> Option<Value>) -> Result<String, Box<dyn std::error::Error>> {
        let status = self.turns(1500, answer).await?;
        if status == "running" {
            return Err("run did not finish".into());
        }
        Ok(status)
    }

    pub async fn turns(&mut self, turns: u32, mut answer: impl FnMut(&str, &Value) -> Option<Value>) -> Result<String, Box<dyn std::error::Error>> {
        for _ in 0..turns {
            self.owner.tick().await?;
            self.spaces.tick().await?;
            self.worker.tick("sandbox").await?;
            self.worker.tick("judge").await?;
            self.answer_asks(&mut answer).await?;
            let status = projects::status(&self.pool, &self.project, self.run).await?;
            if let Some(status) = status.filter(|s| s != "running") {
                for _ in 0..4 {
                    self.owner.tick().await?;
                    self.spaces.tick().await?;
                }
                return Ok(status);
            }
            tokio::time::sleep(std::time::Duration::from_millis(4)).await;
        }
        Ok("running".to_owned())
    }

    async fn answer_asks(&mut self, answer: &mut impl FnMut(&str, &Value) -> Option<Value>) -> Result<(), Box<dyn std::error::Error>> {
        let rows = sqlx::query(
            "SELECT execution, firing, attempt, body FROM flow.step
             WHERE run_id = $1 AND queue = 'wait' AND state = 'queued' ORDER BY firing",
        )
        .bind(self.run)
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let key = (row.try_get("execution")?, row.try_get("firing")?, row.try_get("attempt")?);
            if self.answered.contains(&key) {
                continue;
            }
            let body: Vec<u8> = row.try_get("body")?;
            let job: Value = serde_json::from_str(&codec::unpack(&body)?)?;
            let node = job["node"].as_str().ok_or("ask without node")?.to_owned();
            self.asked.push((node.clone(), job["config"].clone()));
            self.snapshot(&node).await?;
            let Some(value) = answer(&node, &job["config"]) else { continue };
            let step = StepKey { run_id: self.run, execution: key.0, firing: key.1, attempt: key.2 };
            if owner::answer(&self.pool, &self.project, step, value).await? {
                self.answered.insert(key);
            }
        }
        Ok(())
    }

    async fn snapshot(&mut self, node: &str) -> Test {
        let place: String = sqlx::query_scalar("SELECT sandbox_ref FROM flow.scope WHERE run_id = $1 AND state = 'held'")
            .bind(self.run)
            .fetch_one(&self.pool)
            .await?;
        let repo = Path::new(&place);
        let refs = git(repo, &["for-each-ref", "--format=%(refname) %(objectname)"])?;
        self.snapshots.push(Snapshot {
            node: node.to_owned(),
            head: git(repo, &["rev-parse", "HEAD"])?,
            tree: git(repo, &["rev-parse", "HEAD^{tree}"])?,
            dirty: !git(repo, &["status", "--porcelain"])?.is_empty(),
            refs: refs.lines().map(str::to_owned).collect(),
            remotes: git(repo, &["remote"])?,
        });
        Ok(())
    }

    pub async fn outcomes(&self) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        let report = owner::inspect(&self.pool, &self.project, self.run).await?;
        Ok(report["outcomes"].as_array().cloned().ok_or("no outcomes")?)
    }

    pub async fn steps_in(&self, queue: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = $2")
            .bind(self.run)
            .bind(queue)
            .fetch_one(&self.pool)
            .await
    }

    pub async fn assert_replays(&self) -> Test {
        let same = owner::compare_run(&self.pool, &self.project, self.run, None, &self.source).await?;
        assert_eq!(same["matched"], true, "{same}");
        Ok(())
    }
}

pub fn find<'a>(outcomes: &'a [Value], name: &str, generation: u64) -> Option<&'a Value> {
    outcomes.iter().find(|o| o["node"] == name && o["generation"] == generation)
}

pub struct Review {
    pub reviewer: &'static str,
    pub approved: bool,
    pub tree: Option<String>,
}

pub fn review(reviewer: &'static str, approved: bool) -> Review {
    Review { reviewer, approved, tree: None }
}

pub fn operator(rounds: Vec<[Review; 2]>) -> impl FnMut(&str, &Value) -> Option<Value> {
    let (mut a, mut b) = (0usize, 0usize);
    move |node, config| {
        let (position, slot) = match node {
            "spec_review" => return Some(json!(spec_digest())),
            "review_a" => (&mut a, 0),
            "review_b" => (&mut b, 1),
            _ => return None,
        };
        let round = rounds.get(*position)?;
        *position += 1;
        let answer = &round[slot];
        let tree = answer.tree.clone().unwrap_or_else(|| config["prompt"].as_str().unwrap_or_default().to_owned());
        Some(json!({"reviewer": answer.reviewer, "tree": tree, "approved": answer.approved}))
    }
}
