//! The two steps that do work: ask a model, and run a check.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use attractor_steps::blobs;
use attractor_steps::contract::{self, Contract, Parsed};
use attractor_steps::fidelity::{self, Incoming, Preamble, Resolved, ThreadConfig};
use attractor_steps::parallel::{BRANCH_COUNT_KEY, RESULTS_KEY, strip_placeholders};
use attractor_steps::{ExplicitRoutes, OutputStore, Stage};
use execution::ExecutionIdentity;
use execution::controls::LiveTurns;
use frontend_attractor::fidelity::{Fidelity, Source};
use frontend_attractor::kinds::StageOutcome;
use frontend_attractor::{AgentPermissions, Policy};
use ir::{Control, LogStream, Outcome, StepEvent, Value};
use serde::Deserialize;
use serde_json::json;
use smol_str::SmolStr;
use steps::{Interrupt, Steer, Step, StepCtx};

use crate::threads::{Conversation, Earlier, Threads};
use crate::{Ask, Check, StepError, Worker};

/// The run's name and its worker, handed to every step.
pub(crate) struct Host {
    pub run: String,
    pub worker: Arc<dyn Worker>,
    pub threads: Threads,
}

/// How long a check may run when its step sets no `timeout`.
const CHECK_TIMEOUT_MS: u64 = 600_000;

#[derive(Deserialize)]
pub(crate) struct AskConfig {
    node: String,
    #[serde(default)]
    goal: String,
    #[serde(default)]
    prompt: String,
    model: Option<String>,
    provider: Option<String>,
    reasoning_effort: Option<String>,
    speed: Option<String>,
    max_tokens: Option<u64>,
    #[serde(default)]
    fallbacks: BTreeMap<String, Vec<String>>,
    #[serde(default = "yes")]
    project_memory: bool,
    #[serde(default)]
    permissions: AgentPermissions,
    #[serde(flatten)]
    thread: ThreadConfig,
    #[serde(default)]
    incoming: Value,
    #[serde(default)]
    branch: bool,
    #[serde(default)]
    stages: Value,
    #[serde(default)]
    nodes: Value,
    #[serde(default)]
    kv: Value,
    item_data: Option<String>,
    /// The branches a join with a prompt collects, and what they returned.
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    branch_results: Value,
    output_schema: Option<Value>,
    #[serde(default = "two")]
    output_retries: u64,
    on_failure: Option<Policy>,
    on_retries_exhausted: Option<Policy>,
    routes: Option<ExplicitRoutes>,
}

fn two() -> u64 {
    2
}

fn yes() -> bool {
    true
}

impl AskConfig {
    fn resolve(&self, lost: bool) -> Resolved {
        let incoming = Incoming::from_value(&self.incoming);
        fidelity::resolve(&self.thread, &incoming, self.branch, lost)
    }

    /// What the model reads: a summary of the run so far, the step's own
    /// prompt, and the reply format when the step needs one.
    fn prompt(&self, run: &str, fidelity: Fidelity, contract: &Contract) -> String {
        let mut prompt = Preamble {
            goal: &self.goal,
            run_id: run,
            stages: &fidelity::stages(&self.stages),
            nodes: &self.nodes,
            kv: &self.kv,
        }
        .prefix(fidelity);
        if !self.sources.is_empty() {
            prompt.push_str(&branch_results(&self.branch_results));
        }
        prompt.push_str(&self.prompt);
        if let Some(item) = self.item_data.as_deref().filter(|item| !item.is_empty()) {
            prompt.push_str("\n\n");
            prompt.push_str(item);
        }
        prompt.push_str(&contract.prompt_suffix());
        prompt
    }

    /// The step's first question. Each later one changes the key, the prompt
    /// and what it continues.
    fn question(&self, run: &str, fidelity: Fidelity, contract: &Contract, agent: bool) -> Ask {
        let model = self.model.as_deref();
        Ask {
            key: String::new(),
            continues: None,
            node: self.node.clone(),
            model: self.model.clone(),
            provider: self.provider.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            speed: self.speed.clone(),
            max_tokens: self.max_tokens,
            fallbacks: model
                .and_then(|model| self.fallbacks.get(model))
                .cloned()
                .unwrap_or_default(),
            prompt: self.prompt(run, fidelity, contract),
            schema: self.output_schema.clone().filter(Value::is_object),
            project_memory: self.project_memory,
            access: if agent {
                self.permissions
            } else {
                AgentPermissions::ReadOnly
            },
        }
    }
}

/// One section for each branch, in order. Shortened from Petri's prompt step.
fn branch_results(results: &Value) -> String {
    let results = results.as_array().map_or(&[][..], Vec::as_slice);
    let mut text = format!("Results of {} parallel steps:\n", results.len());
    for result in results {
        let field = |key: &str| result[key].as_str().unwrap_or("unknown");
        let _ = write!(
            text,
            "\n### {} ({})\n{:#}\n",
            field("id"),
            field("status"),
            result["context_updates"]
        );
    }
    text.push('\n');
    text
}

async fn ask(mut config: AskConfig, mut ctx: StepCtx, agent: bool) -> Outcome {
    let node = config.node.clone();
    let values = ctx.capability::<OutputStore>();
    if let Some(values) = values.as_deref() {
        let values = values.0.as_ref();
        blobs::restore_fabro_view(&mut config.kv, &mut config.nodes, values).await;
        let results = std::mem::take(&mut config.branch_results);
        config.branch_results = blobs::hydrate(results, values).await;
    }
    strip_placeholders(&mut config.branch_results);
    let mut files = Vec::new();
    let mut stage = match converse(&config, &mut ctx, agent, &mut files).await {
        Ok(stage) => stage,
        Err(StepError::Cancelled) => return Outcome::cancelled(),
        Err(StepError::Failed { class, message }) => {
            Stage::failed(message, &class, config.on_failure)
        }
    };
    // Files stay changed when a later reply fails, so later steps hear of
    // them either way.
    if !files.is_empty() {
        stage.output.insert("files_touched".into(), json!(files));
    }
    keep_large_values(&mut stage, values.as_deref()).await;
    stage
        .with_routing(config.routes, config.kv)
        .with_retries(config.on_retries_exhausted, ctx.is_final_attempt())
        .into_outcome(&node)
}

async fn converse(
    config: &AskConfig,
    ctx: &mut StepCtx,
    agent: bool,
    files: &mut Vec<String>,
) -> Result<Stage, StepError> {
    let host = host(ctx)?;
    let contract = Contract::from_config(config.output_schema.as_ref())
        .map_err(|problem| StepError::failed("bad_config", problem))?;
    // Only an agent keeps a conversation. A prompt step is one question, so
    // it always needs the summary that `full` leaves out.
    let mut resolved = config.resolve(!agent);
    let full = agent && resolved.fidelity == Fidelity::Full;
    let invocation = ctx.capability::<ExecutionIdentity>();
    let invocation = invocation.map(|identity| identity.invocation);
    let thread = resolved.thread.clone().filter(|_| full);
    let thread = thread.map(|name| (invocation, name));
    let mut earlier = None;
    match thread.as_ref().map(|thread| host.threads.take(thread)) {
        None | Some(Earlier::Unused) => {}
        Some(Earlier::Lost) => resolved = config.resolve(true),
        Some(Earlier::Kept(held)) => {
            if held.model == config.model && held.provider == config.provider {
                earlier = Some(held.key);
            } else {
                let note = "this step uses another model, so it starts from a summary";
                ctx.log(LogStream::Stderr, note).await;
                resolved = config.resolve(true);
            }
        }
    }
    let event = json!({
        "kind": "attractor.thread",
        "node": config.node,
        "firing": ctx.firing,
        "attempt": ctx.attempt,
        "fidelity": resolved.fidelity.as_str(),
        "fidelity_source": resolved.fidelity_source.as_str(),
        "thread": resolved.thread,
        "thread_source": resolved.thread_source.map(Source::as_str),
        "reused": earlier.is_some(),
        "backend": "api",
    });
    let _ = ctx.logs.send(StepEvent::Custom(event)).await;
    let mut question = config.question(&host.run, resolved.fidelity, &contract, agent);
    question.continues = earlier;
    let (last, text, parsed) =
        exchange(config, &contract, &host, ctx, question, agent, files).await?;
    if let Some(thread) = thread {
        let conversation = Conversation {
            key: last,
            provider: config.provider.clone(),
            model: config.model.clone(),
        };
        host.threads.keep(thread, conversation);
    }
    Ok(finished(config, &text, parsed))
}

/// Asks until the reply fits the contract and nobody has more to add.
/// Returns the last call's key and reply.
async fn exchange(
    config: &AskConfig,
    contract: &Contract,
    host: &Host,
    ctx: &mut StepCtx,
    mut question: Ask,
    agent: bool,
    files: &mut Vec<String>,
) -> Result<(String, String, Parsed), StepError> {
    let step = step_key(host, ctx);
    let mut guidance = VecDeque::new();
    let mut repairs = 0;
    let mut steers = 0;
    question.key = format!("{step}/0");
    loop {
        save(ctx, &question.key).await?;
        let live = agent.then(|| live_turn(ctx)).flatten();
        let work = host.worker.ask(question.clone());
        let reply = listen(ctx, work, agent.then_some(&mut guidance)).await?;
        drop(live);
        question.continues = Some(question.key.clone());
        if let Some(reply) = reply {
            let text = reply.text;
            ctx.log(LogStream::Stdout, text.clone()).await;
            for file in reply.files {
                if !files.contains(&file) {
                    files.push(file);
                }
            }
            // Someone may have spoken while the reply was being saved.
            while let Ok(control) = ctx.control.try_recv() {
                hear(control, agent.then_some(&mut guidance))?;
            }
            let checked = contract::validate(contract, &text);
            if guidance.is_empty() {
                let problem = match checked {
                    Ok(parsed) => return Ok((question.key, text, parsed)),
                    Err(problem) => problem,
                };
                if repairs >= config.output_retries {
                    let message = format!("no usable reply after {repairs} repairs: {problem}");
                    return Err(StepError::failed("bad_output", message));
                }
                repairs += 1;
                question.key = format!("{step}/{repairs}");
                question.prompt = contract::repair_message(&problem);
                continue;
            }
        } else {
            let event = json!({
                "kind": "attractor.turn.interrupted",
                "node": config.node,
                "firing": ctx.firing,
                "attempt": ctx.attempt,
                "backend": "api",
                "session": question.key,
            });
            let _ = ctx.logs.send(StepEvent::Custom(event)).await;
        }
        steers += 1;
        question.key = format!("{step}/{steers}s");
        while guidance.is_empty() {
            let control = ctx.control.recv().await.ok_or(StepError::Cancelled)?;
            hear(control, Some(&mut guidance))?;
        }
        question.prompt = guidance.pop_front().unwrap_or_default();
    }
}

/// Moves what is too large to copy around into the run's store.
async fn keep_large_values(stage: &mut Stage, values: Option<&OutputStore>) {
    let Some(values) = values.map(|values| values.0.as_ref()) else {
        return;
    };
    blobs::offload_updates(&mut stage.context_updates, values).await;
    if let Some(results) = stage.context_updates.get_mut(RESULTS_KEY) {
        blobs::offload_above(results, values, blobs::FAN_OUT_OFFLOAD_THRESHOLD).await;
    }
    if let Some(stdout) = stage.output.get_mut("stdout") {
        blobs::offload_value(stdout, values).await;
    }
}

/// What a finished step tells the steps after it.
fn finished(config: &AskConfig, text: &str, parsed: Parsed) -> Stage {
    let mut stage = Stage::new(StageOutcome::Succeeded, config.on_failure);
    let excerpt: String = text.chars().take(200).collect();
    stage.output.insert("text".into(), json!(text));
    let mut update = |key: String, value: Value| {
        stage.context_updates.insert(SmolStr::new(key), value);
    };
    if let (false, Value::Array(results)) = (config.sources.is_empty(), &config.branch_results) {
        update(RESULTS_KEY.into(), config.branch_results.clone());
        update(BRANCH_COUNT_KEY.into(), json!(results.len()));
    }
    update(format!("response.{}", config.node), json!(text));
    update("last_response".into(), json!(excerpt));
    update("last_stage".into(), json!(config.node));
    match parsed {
        Parsed::Directive(directive) => directive.apply_to(&mut stage),
        Parsed::Structured(value) => {
            update(format!("output.{}", config.node), value.clone());
            stage.output.insert("structured".into(), value);
        }
        Parsed::Plain => {}
    }
    stage
}

/// A model that may change files.
pub(crate) struct AgentStep;

#[async_trait]
impl Step for AgentStep {
    const NAME: &'static str = "attractor/agent";
    type Config = AskConfig;

    async fn run(&self, config: AskConfig, ctx: StepCtx) -> Outcome {
        ask(config, ctx, true).await
    }
}

/// A model that only answers.
pub(crate) struct PromptStep;

#[async_trait]
impl Step for PromptStep {
    const NAME: &'static str = "attractor/prompt";
    type Config = AskConfig;

    async fn run(&self, config: AskConfig, ctx: StepCtx) -> Outcome {
        ask(config, ctx, false).await
    }
}

/// The start, the end, and any other step that only routes.
pub(crate) struct StageStep;

#[async_trait]
impl Step for StageStep {
    const NAME: &'static str = "attractor/stage";
    type Config = StageConfig;

    async fn run(&self, config: StageConfig, _: StepCtx) -> Outcome {
        Stage::new(StageOutcome::Succeeded, None).into_outcome(&config.node)
    }
}

#[derive(Deserialize)]
pub(crate) struct StageConfig {
    #[serde(default)]
    node: String,
}

#[derive(Deserialize)]
pub(crate) struct CommandConfig {
    node: String,
    script: String,
    timeout_ms: Option<u64>,
    #[serde(default)]
    kv: Value,
    on_failure: Option<Policy>,
    on_retries_exhausted: Option<Policy>,
    routes: Option<ExplicitRoutes>,
}

pub(crate) struct CommandStep;

#[async_trait]
impl Step for CommandStep {
    const NAME: &'static str = "attractor/command";
    type Config = CommandConfig;

    async fn run(&self, config: CommandConfig, mut ctx: StepCtx) -> Outcome {
        // Petri leaves a command's deadline to the step.
        let limit = config.timeout_ms.unwrap_or(CHECK_TIMEOUT_MS);
        let check = run_check(&config.script, &mut ctx);
        let ran = tokio::time::timeout(Duration::from_millis(limit), check)
            .await
            .unwrap_or_else(|_| {
                let message = format!("{} ran longer than {limit} ms", config.script);
                Err(StepError::failed("timeout", message))
            });
        let (mut stage, output) = match ran {
            Ok(report) if report.passed => {
                let stage = Stage::new(StageOutcome::Succeeded, config.on_failure);
                (stage, report.output)
            }
            Ok(report) => {
                let reason = format!("{} failed\n{}", config.script, report.output);
                // The class the breaker reads as repeatable, whatever words
                // the test output holds.
                let stage = Stage::failed(reason, "exit_status:1", config.on_failure);
                (stage, report.output)
            }
            Err(StepError::Cancelled) => return Outcome::cancelled(),
            Err(StepError::Failed { class, message }) => (
                Stage::failed(message, &class, config.on_failure),
                String::new(),
            ),
        };
        ctx.log(LogStream::Stdout, output.clone()).await;
        stage.output.insert("stdout".into(), json!(output));
        stage
            .context_updates
            .insert("command.output".into(), json!(output));
        let values = ctx.capability::<OutputStore>();
        keep_large_values(&mut stage, values.as_deref()).await;
        stage
            .with_routing(config.routes, config.kv)
            .with_retries(config.on_retries_exhausted, ctx.is_final_attempt())
            .into_outcome(&config.node)
    }
}

async fn run_check(script: &str, ctx: &mut StepCtx) -> Result<crate::Report, StepError> {
    let check = Check::parse(script).map_err(|problem| StepError::failed("bad_config", problem))?;
    let host = host(ctx)?;
    let key = step_key(&host, ctx);
    save(ctx, &key).await?;
    let report = listen(ctx, host.worker.check(&key, check), None).await?;
    report.ok_or(StepError::Cancelled)
}

fn host(ctx: &StepCtx) -> Result<Arc<Host>, StepError> {
    ctx.capability::<Host>()
        .ok_or_else(|| StepError::failed("bad_config", "the run has no worker"))
}

/// Names this attempt of this step. A step repeated after a crash gets the
/// same key, so the worker can return the first result.
fn step_key(host: &Host, ctx: &StepCtx) -> String {
    let execution = ctx
        .capability::<ExecutionIdentity>()
        .map_or(0, |identity| identity.execution.raw());
    format!(
        "{}/{execution}/{}/{}",
        host.run,
        ctx.firing.raw(),
        ctx.attempt.raw()
    )
}

/// Waits until every event so far is in the store. Petri saves in the
/// background, so without this a step could do work that a crash forgets.
async fn save(ctx: &StepCtx, key: &str) -> Result<(), StepError> {
    ctx.logs
        .send_acked(StepEvent::Custom(
            json!({ "kind": "scarlett.work", "key": key }),
        ))
        .await
        .map_err(|error| StepError::failed("store", error.to_string()))
}

/// Marks the step as one a person can interrupt, until dropped.
fn live_turn(ctx: &StepCtx) -> Option<execution::controls::LiveTurn> {
    let turns = ctx.capability::<LiveTurns>()?;
    let identity = ctx.capability::<ExecutionIdentity>()?;
    Some(turns.begin(identity.execution, ctx.firing))
}

/// Waits for `work` while collecting what people say into `guidance`.
/// Returns nothing when a person interrupted it, which drops the work. With
/// no `guidance`, the step can't be talked to.
async fn listen<T>(
    ctx: &mut StepCtx,
    work: impl Future<Output = Result<T, StepError>>,
    mut guidance: Option<&mut VecDeque<String>>,
) -> Result<Option<T>, StepError> {
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            control = ctx.control.recv() => match control {
                Some(control) => if hear(control, guidance.as_deref_mut())? {
                    return Ok(None);
                },
                None => return work.await.map(Some),
            },
            result = &mut work => return result.map(Some),
        }
    }
}

/// Takes in one message, and says whether it interrupts the work.
fn hear(control: Control, guidance: Option<&mut VecDeque<String>>) -> Result<bool, StepError> {
    match (control, guidance) {
        (Control::Cancel | Control::Kill, _) => Err(StepError::Cancelled),
        (Control::Deliver(value), Some(guidance)) => {
            if let Some(interrupt) = Interrupt::from_value(&value) {
                if let Some(text) = interrupt.steer {
                    guidance.push_front(text);
                }
                return Ok(true);
            }
            guidance.extend(Steer::from_value(&value).map(|steer| steer.text));
            Ok(false)
        }
        _ => Ok(false),
    }
}
