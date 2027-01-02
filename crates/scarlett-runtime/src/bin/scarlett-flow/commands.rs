use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Subcommand};
use scarlett_flow::{
    Event, Record,
    engine::{Admission, Choice, Target},
    ids::FiringId,
    limits,
};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{
        Worker,
        model::Model,
        sandbox::Judge,
        workspace::{Capabilities, Workspaces},
    },
    store::{shard, types::StepKey},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[path = "service.rs"]
mod service;

type Result<T, E = &'static str> = std::result::Result<T, E>;

#[derive(Subcommand)]
pub(crate) enum Command {
    Install,
    #[command(about = "Save a workflow recovery observation and its replay identity")]
    CaptureRecovery {
        #[command(flatten)]
        target: Run,
        #[arg(long)]
        identity: PathBuf,
    },
    #[command(about = "Compare a saved recovery observation before accepting a recovery claim")]
    VerifyRecovery {
        #[command(flatten)]
        target: Run,
        #[arg(long)]
        identity: PathBuf,
    },
    #[command(
        about = "Refuse new starts on a provisioned version after its last live run has finished"
    )]
    Retire(Version),
    #[command(about = "Re-enable new starts on a retired version")]
    Reopen(Version),
    Start {
        #[arg(long)]
        project: String,
        #[arg(long)]
        key: String,
        #[arg(long)]
        yaml: PathBuf,
        #[arg(long)]
        context: PathBuf,
        #[arg(long)]
        approved: bool,
    },
    Show {
        #[command(flatten)]
        target: Run,
        #[arg(long, value_parser = clap::value_parser!(i32).range(0..32))]
        execution: Option<i32>,
    },
    Answer {
        #[command(flatten)]
        step: Attempt,
        #[arg(long)]
        value: PathBuf,
    },
    #[command(
        about = "Ask the owner to reconsider a pending admission against current policy and funds"
    )]
    Recheck {
        #[command(flatten)]
        step: Attempt,
        #[arg(long)]
        request_id: String,
    },
    #[command(
        about = "Approve or block a pending admission; omit firing and attempt for run admission"
    )]
    Admit {
        #[command(flatten)]
        decision: Decision,
        #[arg(long, requires = "attempt", value_parser = clap::value_parser!(u32).range(1..))]
        firing: Option<u32>,
        #[arg(long, requires = "firing", value_parser = clap::value_parser!(u32).range(1..))]
        attempt: Option<u32>,
        #[arg(long, required_unless_present = "block", conflicts_with = "block")]
        approve: bool,
        #[arg(long, value_name = "REASON")]
        block: Option<String>,
    },
    #[command(about = "Resolve pending routing groups with an ordered JSON array of choices")]
    Route {
        #[command(flatten)]
        decision: Decision,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        firing: u32,
        #[arg(long)]
        attempt: u32,
        #[arg(
            long,
            value_name = "FILE",
            help = "Array of {group, edge, blocked, reason, draw} decisions"
        )]
        choices: PathBuf,
    },
    Cancel(Control),
    Kill(Control),
    Shadow {
        #[arg(long)]
        yaml: PathBuf,
        #[arg(long)]
        records: PathBuf,
    },
    #[command(about = "Validate a workflow file offline without a database")]
    Validate {
        #[arg(long)]
        yaml: PathBuf,
    },
    #[command(about = "Replay a recorded run with proposed routing decisions without dispatching work")]
    ReplayDecisions {
        #[command(flatten)]
        target: Run,
        #[arg(long, value_parser = clap::value_parser!(i32).range(0..32))]
        execution: Option<i32>,
        #[arg(long)]
        choices: PathBuf,
    },
    #[command(about = "Simulate a single-worker scheduler using recorded step timings")]
    ReplayScheduler {
        #[command(flatten)]
        target: Run,
        #[arg(long, default_value_t = 0)]
        execution: i32,
        #[arg(long)]
        queue: String,
        #[arg(long)]
        newest_first: bool,
    },
    #[command(about = "Compare candidate YAML against a recorded run without dispatching any work")]
    Compare {
        #[command(flatten)]
        target: Run,
        #[arg(long, value_parser = clap::value_parser!(i32).range(0..32))]
        execution: Option<i32>,
        #[arg(long)]
        yaml: PathBuf,
    },
    #[command(
        about = "Supervise owner and local noop worker on an installed, dedicated calculation database",
        long_about = "Require an isolated, installed database for noop calculations and ask waits. Only local_lease worker jobs are claimed. Worker and heartbeat batches renew automatically. TERM/INT requests a five-second drain. On failure, restart externally against the same durable database."
    )]
    Service {
        #[command(flatten)]
        identity: Identity,
        #[arg(long, help = "Absolute, dedicated workspace directory")]
        root: PathBuf,
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=16), help = "Maximum concurrent steps")]
        jobs: u8,
    },
    Serve {
        #[command(flatten)]
        identity: Identity,
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        model_cost_microusd: Option<i64>,
        #[arg(
            long,
            help = "Require an explicit admit for each execution and a route for nonempty routing groups"
        )]
        manual_decisions: bool,
    },
    Worker {
        #[command(flatten)]
        identity: Identity,
        #[arg(long)]
        root: PathBuf,
        #[arg(long, requires_all = ["judge_base", "judge_tools"], help = "Absolute path to the trusted titania-check executable")]
        judge: Option<PathBuf>,
        #[arg(long, requires = "judge", value_parser = judge_base_id, help = "Full trusted ancestor commit, not a ref or workflow setting")]
        judge_base: Option<String>,
        #[arg(
            long,
            requires = "judge",
            help = "Offline judge directory containing bin, toolchains, drivers, registry, advisory-dbs and libtitania_dylint.so"
        )]
        judge_tools: Option<PathBuf>,
        #[arg(
            long,
            requires = "judge",
            help = "Private directory on a dedicated filesystem of at most 64 GiB for large release builds"
        )]
        judge_scratch: Option<PathBuf>,
        #[arg(
            long,
            requires = "judge",
            help = "Judge wall-clock deadline in seconds (1–3600, default 900)"
        )]
        judge_timeout_secs: Option<u64>,
        #[arg(long)]
        source: Option<PathBuf>,
        #[arg(long)]
        model: bool,
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u8).range(1..=16), help = "Maximum concurrent steps on this worker")]
        jobs: u8,
    },
}

fn judge_base_id(text: &str) -> Result<String> {
    if !scarlett_flow::check::is_commit_id(text) {
        return Err("judge base must be a full commit id");
    }
    Ok(text.to_ascii_lowercase())
}

#[derive(Args)]
pub(crate) struct Version {
    #[arg(long, value_parser = clap::value_parser!(i32).range(1..))]
    version: i32,
}

#[derive(Args)]
pub(crate) struct Decision {
    #[command(flatten)]
    control: Control,
    #[arg(long, value_parser = clap::value_parser!(i32).range(0..32))]
    execution: i32,
}

struct ServicePolicy {
    standard: StandardPolicy,
    manual: bool,
}

impl owner::Policy for ServicePolicy {
    fn admit(&self, view: &owner::PolicyView, request: &owner::AdmitRequest) -> owner::Reply {
        if self.manual && request.firing.is_none() {
            owner::Reply::Later
        } else {
            self.standard.admit(view, request)
        }
    }

    fn route(&self, view: &owner::PolicyView, request: &owner::RouteRequest) -> owner::Reply {
        if self.manual && !request.groups.is_empty() {
            owner::Reply::Later
        } else {
            self.standard.route(view, request)
        }
    }
}

#[derive(Args)]
pub(crate) struct Identity {
    #[arg(long)]
    owner: String,
    #[arg(long)]
    machine: String,
}

#[derive(Args)]
pub(crate) struct Run {
    #[arg(long)]
    project: String,
    #[arg(long)]
    run: Uuid,
}

#[derive(Args)]
pub(crate) struct Attempt {
    #[command(flatten)]
    target: Run,
    #[arg(long)]
    execution: i32,
    #[arg(long)]
    firing: i64,
    #[arg(long)]
    attempt: i32,
}

impl Attempt {
    fn key(&self) -> StepKey {
        StepKey {
            run_id: self.target.run,
            execution: self.execution,
            firing: self.firing,
            attempt: self.attempt,
        }
    }
}

#[derive(Args)]
pub(crate) struct Control {
    #[command(flatten)]
    target: Run,
    #[arg(long)]
    request_id: String,
}

pub(crate) async fn execute(command: Command) -> Result<Value> {
    match command {
        Command::CaptureRecovery { target, identity } => {
            let identity = recovery_identity(&identity).await?;
            scarlett_runtime::flow::store::recovery_evidence::capture(
                &connect().await?, &target.project, target.run, &identity,
            ).await.map_err(failed)?;
            Ok(json!({"captured": true}))
        }
        Command::VerifyRecovery { target, identity } => {
            let identity = recovery_identity(&identity).await?;
            scarlett_runtime::flow::store::recovery_evidence::verify(
                &connect().await?, &target.project, target.run, &identity,
            ).await.map_err(|_| "recovery evidence missing or divergent")?;
            Ok(json!({"accepted": true, "scope": "persisted workflow state and receipts"}))
        }
        Command::Shadow { yaml, records } => {
            let source = read(&yaml, limits::MAX_WORKFLOW_BYTES).await?;
            let text = read(&records, limits::MAX_LOG_BYTES).await?;
            let log: Vec<Record> =
                serde_json::from_str(&text).map_err(|_| "invalid record list")?;
            let state = owner::shadow(&source, &log)
                .await
                .map_err(|_| "workflow replay rejected")?;
            Ok(json!({"records": state.record_count(), "finished": state.finished()}))
        }
        Command::Validate { yaml } => {
            let source = read(&yaml, limits::MAX_WORKFLOW_BYTES).await?;
            validate(&source)
        }
        Command::ReplayDecisions { target, execution, choices } => {
            let text = read(&choices, limits::MAX_LOG_BYTES).await?;
            let decisions = serde_json::from_str(&text).map_err(|_| "invalid decision list")?;
            owner::replay_with_decisions(&connect().await?, &target.project, target.run, execution, decisions)
                .await.map_err(failed)
        }
        Command::ReplayScheduler { target, execution, queue, newest_first } => {
            owner::replay_scheduler(&connect().await?, &target.project, target.run, execution, &queue, newest_first)
                .await.map_err(failed)
        }
        Command::Compare {
            target,
            execution,
            yaml,
        } => {
            let source = read(&yaml, limits::MAX_WORKFLOW_BYTES).await?;
            owner::compare_run(
                &connect().await?,
                &target.project,
                target.run,
                execution,
                &source,
            )
            .await
            .map_err(failed)
        }
        Command::Install => {
            let shards = owner::install(&connect().await?).await.map_err(failed)?;
            Ok(json!({"version": owner::ENGINE_VERSION, "shards": shards}))
        }
        Command::Retire(version) => set_accepting(version, false).await,
        Command::Reopen(version) => set_accepting(version, true).await,
        Command::Admit {
            decision,
            firing,
            attempt,
            approve,
            block,
        } => {
            let answer = match (approve, block) {
                (true, None) => Admission::Admit,
                (false, Some(reason)) if !reason.trim().is_empty() => Admission::Block(reason),
                _ => return Err("provide --approve or a nonempty --block reason"),
            };
            decide(
                decision,
                Event::Admitted {
                    firing: firing.map(FiringId::new),
                    attempt: attempt.unwrap_or(0),
                    decision: answer,
                },
            )
            .await
        }
        Command::Route {
            decision,
            firing,
            attempt,
            choices,
        } => {
            let input = read(&choices, limits::MAX_PAYLOAD_BYTES).await?;
            let choices: Vec<Choice> =
                serde_json::from_str(&input).map_err(|_| "invalid routing choices")?;
            decide(
                decision,
                Event::Routed {
                    firing: FiringId::new(firing),
                    attempt,
                    choices,
                },
            )
            .await
        }
        Command::Start {
            project,
            key,
            yaml,
            context,
            approved,
        } => {
            if !approved {
                return Err("start requires --approved");
            }
            let source = read(&yaml, limits::MAX_WORKFLOW_BYTES).await?;
            let context = read_value(&context).await?;
            let run = owner::start_yaml(&connect().await?, &project, &key, &source, context)
                .await
                .map_err(failed)?;
            Ok(json!({"run": run.to_string(), "version": owner::ENGINE_VERSION}))
        }
        Command::Show { target, execution } => {
            owner::inspect_execution(&connect().await?, &target.project, target.run, execution)
                .await
                .map_err(failed)
        }
        Command::Recheck { step, request_id } => {
            let accepted = owner::recheck(
                &connect().await?,
                &step.target.project,
                step.key(),
                &request_id,
            )
            .await
            .map_err(failed)?;
            Ok(json!({"accepted": accepted}))
        }
        Command::Answer { step, value } => {
            let accepted = owner::answer(
                &connect().await?,
                &step.target.project,
                step.key(),
                read_value(&value).await?,
            )
            .await
            .map_err(failed)?;
            Ok(json!({"accepted": accepted}))
        }
        Command::Cancel(args) => control(args, Event::Cancel(Target::Root)).await,
        Command::Kill(args) => control(args, Event::Kill(Target::Root)).await,
        Command::Service {
            identity,
            root,
            jobs,
        } => service::run(identity, root, jobs).await,
        Command::Serve {
            identity,
            model_cost_microusd,
            manual_decisions,
        } => {
            let policy = ServicePolicy {
                standard: StandardPolicy {
                    model_cost: model_cost_microusd.unwrap_or_default(),
                    ..StandardPolicy::default()
                },
                manual: manual_decisions,
            };
            let mut owner = Owner::new(connect().await?, identity.owner, identity.machine, policy);
            let stop = CancellationToken::new();
            let service = owner.run(stop.clone());
            tokio::pin!(service);
            tokio::select! {
                result = &mut service => result.map_err(failed)?,
                _ = shutdown() => {
                    stop.cancel();
                    service.await.map_err(failed)?;
                }
            }
            Ok(json!({"stopped": true}))
        }
        Command::Worker {
            identity,
            root,
            judge,
            judge_base,
            judge_tools,
            judge_scratch,
            judge_timeout_secs,
            source,
            model,
            jobs,
        } => {
            if let Some(scratch) = &judge_scratch
                && std::iter::once(&root)
                    .chain(source.as_ref())
                    .any(|path| path.starts_with(scratch) || scratch.starts_with(path))
            {
                return Err("judge scratch must be separate from workspace root and source");
            }
            let judge = match (judge, judge_base, judge_tools) {
                (Some(binary), Some(base), Some(tools)) => Some(Judge::new(
                    &binary,
                    base,
                    &tools,
                    judge_scratch,
                    judge_timeout_secs,
                )?),
                (None, None, None) => None,
                _ => return Err("judge requires --judge, --judge-base and --judge-tools"),
            };
            let pool = connect().await?;
            let model = if model {
                let base =
                    std::env::var("SCARLETT_FLOW_ROUTER_URL").map_err(|_| "router URL required")?;
                let model = match std::env::var("SCARLETT_FLOW_ROUTER_SECRET") {
                    Ok(name) => {
                        use scarlett_runtime::api_vault::{VaultScope, VaultStore};
                        let key = std::env::var("SCARLETT_VAULT_ENCRYPTION_KEY").map_err(|_| "vault key required")?;
                        let org = std::env::var("SCARLETT_FLOW_VAULT_ORG").map_err(|_| "vault organization required")?;
                        let project = std::env::var("SCARLETT_FLOW_VAULT_PROJECT").map_err(|_| "vault project required")?;
                        let home = std::env::var_os("SCARLETT_HOME").ok_or("home required")?;
                        let vault = VaultStore::from_config_key(pool.clone(), &key).map_err(|_| "vault initialization failed")?;
                        let scope = VaultScope::new(org, project).map_err(|_| "invalid vault scope")?;
                        Model::from_vault(&base, pool.clone(), &vault, &scope, &name, home.into())
                            .await.map_err(|_| "model environment unavailable")?
                    }
                    Err(std::env::VarError::NotPresent) => {
                        let token = std::env::var("SCARLETT_FLOW_ROUTER_TOKEN").map_err(|_| "router token required")?;
                        Model::new(&base, token, pool.clone()).map_err(failed)?
                    }
                    Err(_) => return Err("invalid router secret name"),
                };
                Some(model)
            } else {
                None
            };
            let spaces = Workspaces::new(
                pool.clone(),
                identity.machine.clone(),
                identity.owner.clone(),
                root,
                source,
            )
            .await
            .map_err(failed)?
            .with_capabilities(Capabilities {
                model: model.is_some(),
                judge: judge.is_some(),
            });
            let worker = Worker {
                pool,
                machine: identity.machine,
                owner: identity.owner,
                model,
                judge,
                publish: None,
                remote: None,
            };
            run_worker(worker, spaces, jobs).await
        }
    }
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = term.recv() => return,
            _ = tokio::signal::ctrl_c() => return,
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn run_worker(worker: Worker, spaces: Workspaces, jobs: u8) -> Result<Value> {
    spaces.heartbeat().await.map_err(failed)?;
    let jobs = std::num::NonZeroU8::new(jobs).ok_or("jobs must be positive")?;
    tokio::select! {
        _ = shutdown() => (),
        result = poll_spaces(&spaces) => result.map_err(failed)?,
        result = worker.run(jobs) => result.map_err(failed)?,
    }
    Ok(json!({"stopped": true}))
}

async fn poll_spaces(spaces: &Workspaces) -> Result<(), sqlx::Error> {
    loop {
        if !spaces.tick().await? {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}

async fn set_accepting(Version { version }: Version, accepting: bool) -> Result<Value> {
    if !shard::set_accepting(&connect().await?, version, accepting)
        .await
        .map_err(failed)?
    {
        return Err("version not fully provisioned or still has live runs");
    }
    Ok(json!({"version": version, "accepting": accepting}))
}

async fn decide(args: Decision, event: Event) -> Result<Value> {
    let accepted = owner::decide(
        &connect().await?,
        &args.control.target.project,
        args.control.target.run,
        args.execution,
        &args.control.request_id,
        &event,
    )
    .await
    .map_err(failed)?;
    Ok(json!({"accepted": accepted}))
}

async fn control(args: Control, event: Event) -> Result<Value> {
    let accepted = owner::control(
        &connect().await?,
        &args.target.project,
        args.target.run,
        &args.request_id,
        &event,
    )
    .await
    .map_err(failed)?;
    Ok(json!({"accepted": accepted}))
}

async fn connect() -> Result<PgPool> {
    let url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL required")?;
    PgPool::connect(&url)
        .await
        .map_err(|_| "workflow database unavailable")
}

async fn read(path: &Path, limit: usize) -> Result<String> {
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| "cannot open input file")?;
    let metadata = file
        .metadata()
        .await
        .map_err(|_| "cannot stat input file")?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err("invalid input file or size");
    }
    let mut text = String::with_capacity(metadata.len() as usize);
    file.take(limit as u64 + 1)
        .read_to_string(&mut text)
        .await
        .map_err(|_| "cannot read input file")?;
    if text.len() > limit {
        return Err("input exceeds limit");
    }
    Ok(text)
}

async fn recovery_identity(path: &Path) -> Result<scarlett_runtime::flow::store::recovery_evidence::Identity> {
    let text = read(path, 256 * 1024).await?;
    serde_json::from_str(&text).map_err(|_| "invalid recovery identity")
}

async fn read_value(path: &Path) -> Result<Value> {
    let text = read(path, limits::MAX_PAYLOAD_BYTES).await?;
    serde_json::from_str(&text).map_err(|_| "invalid JSON input")
}

fn validate(source: &str) -> Result<Value> {
    let checked = scarlett_flow::yaml::load(source).map_err(|_| "invalid workflow file")?;
    let graph = checked.graph();
    Ok(json!({
        "valid": true,
        "nodes": graph.nodes.len(),
        "edges": graph.edges.len(),
        "entries": graph.entries.len(),
        "digest": checked.digest().iter().map(|byte| format!("{byte:02x}")).collect::<String>(),
        "warnings": checked.warnings().iter().map(|issue| issue.code).collect::<Vec<_>>(),
    }))
}

fn failed(_: sqlx::Error) -> &'static str {
    "flow operation failed"
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = "name: example\nnodes:\n  first:\n    run: first\n    next: second\n  second:\n    run: second\n";

    #[test]
    fn validate_accepts_a_valid_workflow() {
        let value = validate(VALID).expect("valid workflow should validate");
        assert_eq!(value["valid"], true);
        assert_eq!(value["nodes"], 2);
        assert_eq!(value["edges"], 1);
        assert_eq!(value["entries"], 1);
        let digest = value["digest"].as_str().expect("digest should be a string");
        assert_eq!(digest.len(), 64, "digest: {digest}");
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "digest must be lowercase hex: {digest}"
        );
    }

    #[test]
    fn validate_rejects_an_unknown_top_level_key() {
        let source = format!("mystery: true\n{VALID}");
        assert_eq!(validate(&source), Err("invalid workflow file"));
    }

    #[test]
    fn validate_rejects_an_unknown_node_reference() {
        let source = "nodes:\n  first: {run: first, next: missing}\n";
        assert_eq!(validate(source), Err("invalid workflow file"));
    }

    #[test]
    fn validate_digest_is_deterministic() {
        let first = validate(VALID).expect("first validation should succeed");
        let second = validate(VALID).expect("second validation should succeed");
        assert_eq!(first["digest"], second["digest"]);
    }
}
