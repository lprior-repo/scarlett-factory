use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::{Args, Subcommand};
use scarlett_flow::{Event, Record, engine::Target, limits};
use scarlett_runtime::flow::{
    owner::{self, Owner, StandardPolicy},
    steps::{Worker, model::Model, sandbox::Judge, workspace::Workspaces},
    store::types::StepKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Result<T, E = &'static str> = std::result::Result<T, E>;

#[derive(Subcommand)]
pub(crate) enum Command {
    Install,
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
    Cancel(Control),
    Kill(Control),
    Shadow {
        #[arg(long)]
        yaml: PathBuf,
        #[arg(long)]
        records: PathBuf,
    },
    Serve {
        #[command(flatten)]
        identity: Identity,
        #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
        model_cost_microusd: Option<i64>,
    },
    Worker {
        #[command(flatten)]
        identity: Identity,
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        judge: Option<PathBuf>,
        #[arg(long)]
        source: Option<PathBuf>,
        #[arg(long)]
        model: bool,
    },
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
        Command::Install => {
            let shards = owner::install(&connect().await?).await.map_err(failed)?;
            Ok(json!({"version": owner::ENGINE_VERSION, "shards": shards}))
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
        Command::Serve {
            identity,
            model_cost_microusd,
        } => {
            let policy = StandardPolicy {
                model_cost: model_cost_microusd.unwrap_or_default(),
                ..StandardPolicy::default()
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
            source,
            model,
        } => {
            let pool = connect().await?;
            let model = if model {
                let base =
                    std::env::var("SCARLETT_FLOW_ROUTER_URL").map_err(|_| "router URL required")?;
                let token = std::env::var("SCARLETT_FLOW_ROUTER_TOKEN")
                    .map_err(|_| "router token required")?;
                Some(Model::new(&base, token, pool.clone()).map_err(failed)?)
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
            .map_err(failed)?;
            let worker = Worker {
                pool,
                machine: identity.machine,
                owner: identity.owner,
                model,
                judge: judge.map(|binary| Judge { binary }),
                publish: None,
            };
            run_worker(worker, spaces).await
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

async fn run_worker(worker: Worker, spaces: Workspaces) -> Result<Value> {
    let stop = shutdown();
    tokio::pin!(stop);
    let mut heartbeat = tokio::time::interval(Duration::from_secs(10));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let work = poll(&worker, &spaces);
    tokio::pin!(work);
    loop {
        tokio::select! {
            _ = &mut stop => return Ok(json!({"stopped": true})),
            _ = heartbeat.tick() => spaces.heartbeat().await.map_err(failed)?,
            result = &mut work => return result.map_err(failed),
        }
    }
}

async fn poll(worker: &Worker, spaces: &Workspaces) -> Result<Value, sqlx::Error> {
    loop {
        let mut busy = spaces.tick().await?;
        for queue in ["local_lease", "sandbox", "model"] {
            busy |= worker.tick(queue).await?;
        }
        if !busy {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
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

async fn read_value(path: &Path) -> Result<Value> {
    let text = read(path, limits::MAX_PAYLOAD_BYTES).await?;
    serde_json::from_str(&text).map_err(|_| "invalid JSON input")
}

fn failed(_: sqlx::Error) -> &'static str {
    "flow operation failed"
}
