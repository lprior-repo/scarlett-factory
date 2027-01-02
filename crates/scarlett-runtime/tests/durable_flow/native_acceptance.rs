
use std::{
    path::Path,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use scarlett_flow::engine::{Outcome, Status};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{Job, Signals, StepInput, StepKind, Worker, model::Model, results},
    store::{
        expiry, steps,
        types::{StepClaim, StepKey},
    },
};
use serde_json::{Value, json};
use sqlx::{ConnectOptions, PgPool};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    process::{Child, Command},
    task::JoinHandle,
    time::{sleep, timeout},
};
use uuid::Uuid;

mod prompt_files;
mod skill_commands;

#[tokio::test]
async fn admission_rejects_unregistered_executors_without_creating_a_run() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let source = "nodes: {unsafe: {step: unknown_executor, config: {command: ignored}}}";
    assert!(owner::start_yaml(pool, PROJECT, "unknown-executor", source, json!({})).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM flow.run WHERE project_id = $1 AND start_key = $2")
        .bind(PROJECT)
        .bind("unknown-executor")
        .fetch_one(pool)
        .await?;
    assert_eq!(count, 0);
    let accepted = owner::start_yaml(pool, PROJECT, "registered-noop", "nodes: {done: {step: noop}}", json!({})).await?;
    let report = owner::inspect(pool, PROJECT, accepted).await?;
    assert_eq!(report["project"], PROJECT);
    Ok(())
}

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Driver = Owner<StandardPolicy>;

const PROJECT: &str = "native-acceptance";
const MACHINE: &str = "native-machine";
const PRICE: i64 = 73;
const ANSWER: &str = "echo: Summarize this input";
const MODEL: &str = "nodes: {summarize: {step: model, config: {prompt: 'Summarize this input'}}}";
const DEADLINE: Duration = Duration::from_secs(45);

struct FakeModel {
    endpoint: String,
    posts: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for FakeModel {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeModel {
    async fn start() -> Test<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let posts = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&posts);
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, Arc::clone(&counter)));
            }
        });
        Ok(Self {
            endpoint,
            posts,
            task,
        })
    }

    fn posts(&self) -> usize {
        self.posts.load(Ordering::SeqCst)
    }

    fn model(&self, pool: &PgPool) -> Test<Model> {
        Ok(Model::new(&self.endpoint, "local".into(), pool.clone())?)
    }

    fn worker(&self, pool: &PgPool, owner: &str) -> Test<Worker> {
        Ok(Worker {
            pool: pool.clone(),
            machine: MACHINE.into(),
            owner: owner.into(),
            model: Some(self.model(pool)?),
            judge: None,
            publish: None,
            remote: None,
        })
    }
}

async fn serve(mut stream: tokio::net::TcpStream, posts: Arc<AtomicUsize>) {
    let _ = respond(&mut stream, &posts).await;
}

async fn respond(stream: &mut tokio::net::TcpStream, posts: &AtomicUsize) -> Test {
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head, start, length) = loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err("closed before request head".into());
        }
        request.extend_from_slice(&chunk[..read]);
        if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .and_then(|value| value.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (head, end + 4, end + 4 + length);
        }
    };
    while request.len() < length {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Err("closed before request body".into());
        }
        request.extend_from_slice(&chunk[..read]);
    }
    if !head.starts_with("post /v1/chat/completions ") {
        stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    }
    let body: Value = serde_json::from_slice(&request[start..length])?;
    let prompt = body["messages"]
        .as_array()
        .and_then(|messages| messages.iter().rev().find(|m| m["role"] == "user"))
        .and_then(|message| message["content"].as_str())
        .ok_or("missing user prompt")?
        .to_owned();
    let number = posts.fetch_add(1, Ordering::SeqCst) + 1;
    let content = if prompt == "structured response" {
        json!({"items": [1, {"ok": true}]}).to_string()
    } else {
        format!("echo: {prompt}")
    };
    let reply = json!({"choices": [{"message": {"content": content}}]}).to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nX-Request-Id: req-{number}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
        reply.len()
    );
    stream.write_all(response.as_bytes()).await?;
    Ok(())
}

async fn shard_of(pool: &PgPool, run: Uuid) -> Result<i16, sqlx::Error> {
    sqlx::query_scalar("SELECT shard FROM flow.run WHERE run_id = $1")
        .bind(run)
        .fetch_one(pool)
        .await
}

async fn driver(pool: &PgPool, run: Uuid, name: &str) -> Test<Driver> {
    let policy = StandardPolicy {
        model_cost: PRICE,
        ..StandardPolicy::default()
    };
    let mut owner = Owner::new(pool.clone(), name.into(), MACHINE.into(), policy);
    assert!(owner.claim(shard_of(pool, run).await?).await?);
    owner.tick().await?;
    Ok(owner)
}

async fn start_model(pool: &PgPool, name: &str) -> Test<(Uuid, Driver)> {
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2) ON CONFLICT (project_id) DO UPDATE SET ceiling = EXCLUDED.ceiling")
        .bind(PROJECT)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let run = owner::start_yaml(pool, PROJECT, "native-model", MODEL, json!({})).await?;
    let first = driver(pool, run, name).await?;
    Ok((run, first))
}

async fn takeover(pool: &PgPool, run: Uuid, crashed: Driver, name: &str) -> Test<Driver> {
    drop(crashed);
    super::expire(pool, shard_of(pool, run).await?).await?;
    driver(pool, run, name).await
}

#[derive(Debug, PartialEq, Eq)]
struct Durable {
    records: i64,
    inbox: i64,
    applied: i64,
    steps: Vec<(String, i64, Option<String>)>,
    receipts: i64,
    saved_outcomes: i64,
    budget: (i64, i64),
    lease_no: i64,
}

async fn durable(pool: &PgPool, run: Uuid) -> Test<Durable> {
    let (records, inbox, applied, receipts, saved_outcomes): (i64, i64, i64, i64, i64) =
        sqlx::query_as(
            "SELECT (SELECT count(*) FROM flow.record WHERE run_id = $1),
                    (SELECT count(*) FROM flow.inbox WHERE run_id = $1),
                    (SELECT count(*) FROM flow.inbox WHERE run_id = $1 AND applied_at IS NOT NULL),
                    (SELECT count(*) FROM flow.model_receipt WHERE run_id = $1),
                    (SELECT count(*) FROM flow.model_receipt WHERE run_id = $1 AND outcome IS NOT NULL)",
        )
        .bind(run)
        .fetch_one(pool)
        .await?;
    let steps = sqlx::query_as(
        "SELECT state, claim_no, claimed_by FROM flow.step WHERE run_id = $1 ORDER BY firing, attempt",
    )
    .bind(run)
    .fetch_all(pool)
    .await?;
    let budget = sqlx::query_as("SELECT reserved, spent FROM flow.budget WHERE project_id = $1")
        .bind(PROJECT)
        .fetch_one(pool)
        .await?;
    let lease_no = sqlx::query_scalar("SELECT lease_no FROM flow.shard WHERE shard = $1")
        .bind(shard_of(pool, run).await?)
        .fetch_one(pool)
        .await?;
    Ok(Durable {
        records,
        inbox,
        applied,
        steps,
        receipts,
        saved_outcomes,
        budget,
        lease_no,
    })
}

async fn lose_claim(pool: &PgPool, claim: &StepClaim) -> Test {
    let key = claim.key;
    let expired = sqlx::query(
        "UPDATE flow.step SET claim_until = clock_timestamp() - interval '1 second'
         WHERE run_id = $1 AND execution = $2 AND firing = $3 AND attempt = $4
           AND claim_no = $5 AND claimed_by = $6 AND state = 'running'",
    )
    .bind(key.run_id)
    .bind(key.execution)
    .bind(key.firing)
    .bind(key.attempt)
    .bind(claim.claim_no)
    .bind(&claim.owner)
    .execute(pool)
    .await?;
    assert_eq!(expired.rows_affected(), 1);
    assert_eq!(expiry::sweep(pool, 1).await?, 1);
    Ok(())
}

async fn claim_model(pool: &PgPool, owner: &str) -> Test<StepClaim> {
    Ok(steps::claim(pool, "model", MACHINE, owner, 30_000)
        .await?
        .ok_or("model step was not queued")?)
}

async fn run_unacknowledged(model: &Model, claim: &StepClaim) -> Test<Outcome> {
    let job: Job = serde_json::from_str(&claim.body)?;
    let input = StepInput {
        key: claim.key,
        job,
        claim_no: claim.claim_no,
    };
    Ok(model.run(input, Signals::default()).await)
}

async fn assert_settled_once(
    pool: &PgPool,
    run: Uuid,
    fake: &FakeModel,
    claim_no: i64,
    records: i64,
) -> Test<Value> {
    assert_eq!(fake.posts(), 1);
    let state = durable(pool, run).await?;
    assert_eq!(state.receipts, 1);
    assert_eq!(state.saved_outcomes, 1);
    assert_eq!(state.budget, (0, PRICE));
    assert_eq!(state.steps, [("done".into(), claim_no, None)]);
    assert_eq!(state.inbox, state.applied);
    assert_eq!(state.records, records);
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success", "{report}");
    assert_eq!(report["outcomes"][0]["output"], ANSWER);
    assert_eq!(report["outcomes"][0]["attempts"], 1);
    assert_eq!(report["cost_microusd"], PRICE);
    Ok(report)
}

async fn assert_replay_equal(
    pool: &PgPool,
    run: Uuid,
    owner: Driver,
    report: &Value,
    name: &str,
) -> Test {
    let before = durable(pool, run).await?;
    drop(owner);
    super::expire(pool, shard_of(pool, run).await?).await?;
    let mut replayed = driver(pool, run, name).await?;
    replayed.tick().await?;
    let after = durable(pool, run).await?;
    assert_eq!(after.records, before.records);
    assert_eq!(after.budget, before.budget);
    assert_eq!(after.steps, before.steps);
    assert_eq!(&owner::inspect(pool, PROJECT, run).await?, report);
    Ok(())
}

fn service(pool: &PgPool, root: &Path, name: &str) -> Command {
    let url = pool.connect_options().to_url_lossy();
    let mut command = Command::new(env!("CARGO_BIN_EXE_scarlett-flow"));
    command
        .env_clear()
        .env("DATABASE_URL", url.as_str())
        .args(["service", "--owner", name, "--machine", name, "--root"])
        .arg(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    command
}

async fn await_readiness(child: &mut Child) -> Test {
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut lines = BufReader::new(stdout.take(4096)).lines();
    let ready = lines.next_line().await?.ok_or("missing readiness")?;
    let ready: Value = serde_json::from_str(&ready)?;
    assert_eq!(ready["ready"], true);
    assert_eq!(ready["jobs"], 1);
    assert_eq!(ready["version"], owner::ENGINE_VERSION);
    Ok(())
}

async fn await_until<F, Fut>(child: &mut Child, mut probe: F) -> Test
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Test<bool>>,
{
    timeout(DEADLINE, async {
        loop {
            if child.try_wait()?.is_some() {
                return Err("service exited early".into());
            }
            if probe().await? {
                return Ok(());
            }
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await?
}

async fn waiting_ask(pool: &PgPool, run: Uuid) -> Test<bool> {
    let live: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.step WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok(live == 1)
}

async fn ask_key(pool: &PgPool, run: Uuid) -> Test<StepKey> {
    let (execution, firing, attempt): (i32, i64, i32) = sqlx::query_as(
        "SELECT execution, firing, attempt FROM flow.step
         WHERE run_id = $1 AND queue = 'wait' AND state = 'queued'",
    )
    .bind(run)
    .fetch_one(pool)
    .await?;
    Ok(StepKey {
        run_id: run,
        execution,
        firing,
        attempt,
    })
}

#[tokio::test]
async fn native_supervised_owner_executes_admitted_yaml() -> Test {
    let db = super::blank_fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let run = owner::start_yaml(
        pool,
        PROJECT,
        "supervised",
        "nodes:\n  begin: {step: noop, config: {seed: 17}, next: confirm}\n  confirm: {step: ask, config: {question: Ready}, next: finish}\n  finish: {step: noop, config: {done: true}}\n",
        json!({}),
    )
    .await?;
    let root = tempfile::tempdir()?;

    let mut first = service(pool, root.path(), "native-a").spawn()?;
    await_readiness(&mut first).await?;
    await_until(&mut first, || waiting_ask(pool, run)).await?;
    first.kill().await?;
    let parked = durable_flow_steps(pool, run).await?;
    assert_eq!(
        parked,
        [
            ("done".to_owned(), 0_i64, "local_lease".to_owned()),
            ("queued".to_owned(), 0, "wait".to_owned())
        ]
    );
    let parked_records = record_count(pool, run).await?;
    let key = ask_key(pool, run).await?;

    super::expire(pool, shard_of(pool, run).await?).await?;
    let mut second = service(pool, root.path(), "native-b").spawn()?;
    await_readiness(&mut second).await?;
    assert!(owner::answer(pool, PROJECT, key, json!("confirmed")).await?);
    let finish = await_until(&mut second, || async {
        let report = owner::inspect(pool, PROJECT, run).await?;
        Ok(report["status"] == "success")
    })
    .await;
    second.kill().await?;
    finish?;

    assert_eq!(
        durable_flow_steps(pool, run).await?,
        [
            ("done".to_owned(), 0_i64, "local_lease".to_owned()),
            ("done".to_owned(), 0, "wait".to_owned()),
            ("done".to_owned(), 0, "local_lease".to_owned())
        ]
    );
    let report = owner::inspect(pool, PROJECT, run).await?;
    let outputs: Vec<&Value> = report["outcomes"]
        .as_array()
        .ok_or("missing outcomes")?
        .iter()
        .map(|outcome| &outcome["output"])
        .collect();
    assert_eq!(
        outputs,
        [&json!({"seed": 17}), &json!("confirmed"), &json!({"done": true})]
    );
    let nodes: Vec<&Value> = report["outcomes"]
        .as_array()
        .ok_or("missing outcomes")?
        .iter()
        .map(|outcome| &outcome["node"])
        .collect();
    assert_eq!(nodes, [&json!("begin"), &json!("confirm"), &json!("finish")]);
    assert!(record_count(pool, run).await? > parked_records);
    let balance: (i64, i64) = sqlx::query_as("SELECT reserved, spent FROM flow.budget WHERE project_id = $1")
        .bind(PROJECT)
        .fetch_one(pool)
        .await?;
    assert_eq!(balance, (0, 0));

    let finished_records = record_count(pool, run).await?;
    super::expire(pool, shard_of(pool, run).await?).await?;
    let mut replayed = Owner::new(
        pool.clone(),
        "native-replay".into(),
        MACHINE.into(),
        StandardPolicy::default(),
    );
    replayed.claim(shard_of(pool, run).await?).await?;
    replayed.tick().await?;
    assert_eq!(record_count(pool, run).await?, finished_records);
    assert_eq!(owner::inspect(pool, PROJECT, run).await?, report);
    Ok(())
}

async fn durable_flow_steps(pool: &PgPool, run: Uuid) -> Test<Vec<(String, i64, String)>> {
    Ok(sqlx::query_as(
        "SELECT state, claim_no, queue FROM flow.step WHERE run_id = $1 ORDER BY firing, attempt",
    )
    .bind(run)
    .fetch_all(pool)
    .await?)
}

async fn record_count(pool: &PgPool, run: Uuid) -> Test<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM flow.record WHERE run_id = $1")
            .bind(run)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn native_lost_ack_does_not_duplicate_accepted_effect() -> Test {
    before_dispatch().await?;
    after_dispatch_before_ack().await?;
    after_commit_before_projection().await
}

#[tokio::test]
async fn model_answer_reaches_the_following_native_node() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2)")
        .bind(PROJECT)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let provider = FakeModel::start().await?;
    let graph = "nodes:\n  summarize: {step: model, config: {prompt: 'Summarize this input'}, next: consume}\n  consume: {step: noop, config: {answer: '${{ nodes.summarize.output }}'}}\n";
    let run = owner::start_yaml(pool, PROJECT, "model-downstream", graph, json!({})).await?;
    let mut owner = driver(pool, run, "model-downstream-owner").await?;
    let worker = provider.worker(pool, "model-downstream-worker")?;
    for _ in 0..16 {
        owner.tick().await?;
        worker.tick("model").await?;
        if owner::inspect(pool, PROJECT, run).await?["status"] == "success" {
            break;
        }
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success");
    let consumed = report["outcomes"].as_array().ok_or("missing outcomes")?
        .iter().find(|outcome| outcome["node"] == "consume")
        .ok_or("following node did not execute")?;
    assert_eq!(consumed["output"], json!({"answer": ANSWER}));
    assert_eq!(provider.posts(), 1);
    Ok(())
}

#[tokio::test]
async fn vault_credential_and_home_skill_reach_model_during_workflow() -> Test {
    use scarlett_runtime::api_vault::{SecretType, VaultScope, VaultStore};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    let mut tx = pool.begin().await?;
    VaultStore::ensure_schema_in(&mut tx).await?;
    tx.commit().await?;
    let vault = VaultStore::new(pool.clone(), [42; 32])?;
    let scope = VaultScope::new("org", PROJECT)?;
    vault.set_secret(&scope, "ROUTER_TOKEN", "vault-only-token", SecretType::Token, None).await?;
    let home = tempfile::tempdir()?;
    let skill = home.path().join("skills").join("review");
    tokio::fs::create_dir_all(&skill).await?;
    tokio::fs::write(skill.join("SKILL.md"), "Inspect $ARGUMENTS carefully").await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await?;
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let n = socket.read(&mut chunk).await?;
            if n == 0 { break; }
            request.extend_from_slice(&chunk[..n]);
            if let Some(end) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&request[..end]);
                let length = head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|n| n.parse::<usize>().ok())).unwrap_or(0);
                if request.len() >= end + 4 + length { break; }
            }
        }
        let body = r#"{"choices":[{"message":{"content":"reviewed"}}]}"#;
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await?;
        Ok::<_, std::io::Error>(request)
    });
    let model = Model::from_vault(&endpoint, pool.clone(), &vault, &scope, "ROUTER_TOKEN", home.path().to_owned()).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2)").bind(PROJECT).bind(PRICE).execute(pool).await?;
    let graph = "nodes: {prior: {step: noop, config: {revision: submitted}, next: review}, review: {step: model, config: {model: 'chosen-model', prompt: '/review changes'}}}";
    let run = owner::start_yaml(pool, PROJECT, "vault-home", graph, json!({})).await?;
    let mut owner = driver(pool, run, "vault-home-owner").await?;
    let worker = Worker { pool: pool.clone(), machine: MACHINE.into(), owner: "vault-home-worker".into(), model: Some(model), judge: None, publish: None, remote: None };
    for _ in 0..16 {
        owner.tick().await?;
        worker.tick("model").await?;
        if owner::inspect(pool, PROJECT, run).await?["status"] == "success" { break; }
    }
    let report = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["skills_homes"], json!([home.path().join("skills").to_str().ok_or("invalid home")?]));
    let request = String::from_utf8(server.await??)?;
    let (headers, body) = request.split_once("\r\n\r\n").ok_or("missing request body")?;
    assert!(headers.to_ascii_lowercase().contains("authorization: bearer vault-only-token"));
    let body: Value = serde_json::from_str(body)?;
    assert_eq!(body["model"], "chosen-model");
    assert_eq!(body["messages"][0]["content"], "Workflow context: [{\"revision\":\"submitted\"}]\n\nInspect changes carefully");
    Ok(())
}

#[tokio::test]
async fn structured_model_output_survives_owner_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2)")
        .bind(PROJECT)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let provider = FakeModel::start().await?;
    let graph = "nodes:\n  produce: {step: model, config: {prompt: 'structured response', output_format: json}, next: confirm}\n  confirm: {step: ask, config: {question: 'Continue?'}}\n";
    let run = owner::start_yaml(pool, PROJECT, "structured-model", graph, json!({})).await?;
    let mut first = driver(pool, run, "structured-first").await?;
    let worker = provider.worker(pool, "structured-worker")?;
    for _ in 0..16 {
        first.tick().await?;
        worker.tick("model").await?;
        let report = owner::inspect(pool, PROJECT, run).await?;
        if report["outcomes"].as_array().is_some_and(|outcomes| !outcomes.is_empty()) {
            break;
        }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["outcomes"][0]["output"], json!({"items": [1, {"ok": true}]}));
    let mut second = takeover(pool, run, first, "structured-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["outcomes"][0]["output"], before["outcomes"][0]["output"]);
    assert_eq!(provider.posts(), 1);
    Ok(())
}

#[tokio::test]
async fn model_schema_mismatch_fails_each_attempt_and_replays_failure() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2)")
        .bind(PROJECT).bind(PRICE * 4).execute(pool).await?;
    let provider = FakeModel::start().await?;
    let invalid = "nodes: {produce: {step: model, config: {prompt: go, output_schema: {type: nonsense}}}}";
    assert!(owner::start_yaml(pool, PROJECT, "invalid-model-schema", invalid, json!({})).await.is_err());
    let graph = "nodes: {produce: {step: model, config: {prompt: 'structured response', output_format: json, output_schema: {type: object, required: [missing]}}, retry: {attempts: 2, delay: 1ms, factor: 1}}}";
    let run = owner::start_yaml(pool, PROJECT, "model-schema", graph, json!({})).await?;
    let mut first = driver(pool, run, "model-schema-first").await?;
    let worker = provider.worker(pool, "model-schema-worker")?;
    for _ in 0..40 {
        first.tick().await?;
        worker.tick("model").await?;
        sqlx::query("UPDATE flow.timer SET due_at=clock_timestamp()-interval '1 second' WHERE run_id=$1 AND kind='retry'")
            .bind(run).execute(pool).await?;
        if owner::inspect(pool, PROJECT, run).await?["status"] == "failed" { break; }
    }
    let before = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(before["status"], "failed");
    assert_eq!(provider.posts(), 2);
    assert_eq!(before["outcomes"][0]["error"]["code"], "model_output_schema");
    assert!(before["outcomes"][0]["output"].is_null());
    let mut second = takeover(pool, run, first, "model-schema-second").await?;
    second.tick().await?;
    let after = owner::inspect(pool, PROJECT, run).await?;
    assert_eq!(after["status"], "failed");
    assert_eq!(after["outcomes"], before["outcomes"]);
    assert_eq!(provider.posts(), 2);
    Ok(())
}

async fn before_dispatch() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let fake = FakeModel::start().await?;
    let (run, first) = start_model(pool, "owner-a").await?;
    let queued = durable(pool, run).await?;
    assert_eq!(queued.steps, [("queued".into(), 0, None)]);
    assert_eq!(queued.budget, (PRICE, 0));
    assert_eq!((queued.receipts, fake.posts()), (0, 0));

    let second = takeover(pool, run, first, "owner-b").await?;
    let recovered = durable(pool, run).await?;
    assert_eq!(recovered.steps, queued.steps);
    assert_eq!(recovered.records, queued.records);
    assert_eq!(recovered.budget, (PRICE, 0));
    assert_eq!(recovered.lease_no, queued.lease_no + 1);

    let lost = claim_model(pool, "worker-lost").await?;
    assert_eq!(lost.claim_no, 1);
    lose_claim(pool, &lost).await?;
    assert_eq!((durable(pool, run).await?.receipts, fake.posts()), (0, 0));

    assert!(fake.worker(pool, "worker-b")?.tick("model").await?);
    let mut second = second;
    second.tick().await?;
    let report = assert_settled_once(pool, run, &fake, 2, recovered.records + 1).await?;
    assert_replay_equal(pool, run, second, &report, "owner-c").await
}

async fn after_dispatch_before_ack() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let fake = FakeModel::start().await?;
    let (run, first) = start_model(pool, "owner-a").await?;
    let queued = durable(pool, run).await?;

    let lost = claim_model(pool, "worker-lost").await?;
    let outcome = run_unacknowledged(&fake.model(pool)?, &lost).await?;
    assert_eq!(outcome.status, Status::Success);
    assert_eq!(*outcome.output, ANSWER);
    let committed = durable(pool, run).await?;
    assert_eq!((fake.posts(), committed.receipts, committed.saved_outcomes), (1, 1, 1));
    assert_eq!(committed.steps, [("running".into(), 1, Some("worker-lost".into()))]);
    assert_eq!(committed.inbox, queued.inbox);
    assert_eq!(committed.budget, (PRICE, 0));
    lose_claim(pool, &lost).await?;
    assert_eq!(durable(pool, run).await?.steps, [("queued".into(), 1, None)]);

    let mut second = takeover(pool, run, first, "owner-b").await?;
    assert!(fake.worker(pool, "worker-b")?.tick("model").await?);
    second.tick().await?;
    let report = assert_settled_once(pool, run, &fake, 2, queued.records + 1).await?;
    assert_replay_equal(pool, run, second, &report, "owner-c").await
}

async fn after_commit_before_projection() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let fake = FakeModel::start().await?;
    let (run, first) = start_model(pool, "owner-a").await?;
    let queued = durable(pool, run).await?;

    assert!(fake.worker(pool, "worker-a")?.tick("model").await?);
    let committed = durable(pool, run).await?;
    assert_eq!(committed.steps, [("done".into(), 1, None)]);
    assert_eq!(committed.inbox, queued.inbox + 1);
    assert_eq!(committed.applied, queued.applied);
    assert_eq!(committed.records, queued.records);
    assert_eq!(committed.budget, (PRICE, 0));
    assert_eq!(committed.receipts, 1);

    let second = takeover(pool, run, first, "owner-b").await?;
    let report = assert_settled_once(pool, run, &fake, 1, queued.records + 1).await?;
    assert_replay_equal(pool, run, second, &report, "owner-c").await
}

#[tokio::test]
async fn native_stale_worker_cannot_settle_after_takeover() -> Test {
    let db = super::fixture().await?;
    let pool = &db.pool;
    let fake = FakeModel::start().await?;
    let (run, old_owner) = start_model(pool, "owner-a").await?;
    let queued = durable(pool, run).await?;

    let old = claim_model(pool, "worker-old").await?;
    let stale_body = results::finish(old.key, run_unacknowledged(&fake.model(pool)?, &old).await?)?;
    lose_claim(pool, &old).await?;
    super::expire(pool, shard_of(pool, run).await?).await?;
    let mut new_owner = driver(pool, run, "owner-b").await?;
    assert_eq!(durable(pool, run).await?.lease_no, queued.lease_no + 1);

    assert!(fake.worker(pool, "worker-new")?.tick("model").await?);
    let settled = durable(pool, run).await?;
    assert_eq!(settled.steps, [("done".into(), 2, None)]);
    assert_eq!(settled.inbox, queued.inbox + 1);
    assert_eq!(settled.records, queued.records);

    assert!(!steps::complete(pool, &old, &stale_body).await?);
    assert!(!steps::complete(pool, &old, "{\"late\":true}").await?);
    assert_eq!(durable(pool, run).await?, settled);

    let mut old_owner = old_owner;
    assert_eq!(old_owner.tick().await?, 0);
    assert_eq!(durable(pool, run).await?, settled);

    new_owner.tick().await?;
    let report = assert_settled_once(pool, run, &fake, 2, queued.records + 1).await?;
    assert_replay_equal(pool, run, new_owner, &report, "owner-c").await
}
