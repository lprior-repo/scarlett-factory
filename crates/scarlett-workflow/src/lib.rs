//! Runs workflow files on Petri, the engine Fabro uses.
//!
//! Every event is saved to a [`RunStore`] before it is acted on, so a run
//! continues after a crash from where it stopped. The caller supplies a
//! [`Worker`] to call models and run checks. Workflow text never reaches a
//! shell: a script is read into a [`Check`] or refused.

mod check;
mod steps;
mod threads;
mod values;

use std::io;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use attractor_steps::contract::Contract;
use attractor_steps::{
    BranchStep, FanInStep, ForkStep, HumanStep, OutputStore, WaitStep, WorkflowStep,
};
use execution::host::{
    self, ForkOptions, ForkPosition, HostError, HostRun, fork_from, stored_root_graph, stored_state,
};
use execution::inspect::inspect_run;
use execution::watchdog::StallWatchdog;
use execution::{
    ExecutionObserver, InterviewDispatcher, InvocationId, Middleware, read_execution_log,
};
use frontend::{CompileInputs, Lowered};
use frontend_attractor::condition::{self, Condition};
use frontend_attractor::kinds::GOAL_CHECK_NODE;
use frontend_fabro::Fabro;
use ir::{Graph, LogStream, RunStatus, Value};
use runtime::driver::StepLogStore;
use runtime::steps::NoopStep;
use runtime::{RunOptions, Runtime};
use store::{Access, MemoryRunStore, RunKey, RunStore, StoreError};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::AbortOnDropHandle;

pub use check::Check;
pub use execution::controls::{ControlError, ControlService};
pub use execution::inspect::RunInspection;
pub use execution::{InterviewReply, InterviewRequest, Interviewer};
pub use frontend::{DirFiles, FileSource, MapFiles, NoFiles};
pub use frontend_attractor::AgentPermissions;
pub use store;

/// One question for a model.
#[derive(Clone, Debug)]
pub struct Ask {
    /// Names this call. It is the same after a crash, so a worker can return
    /// the first answer instead of paying for a second.
    pub key: String,
    /// The earlier call whose conversation this one carries on. The worker
    /// adds `prompt` to that conversation, tool calls and all. An earlier
    /// call that was interrupted counts, with whatever it had done.
    pub continues: Option<String>,
    pub node: String,
    pub model: Option<String>,
    pub provider: Option<String>,
    pub reasoning_effort: Option<String>,
    /// `standard` or `fast`.
    pub speed: Option<String>,
    pub max_tokens: Option<u64>,
    /// Models to try, in order, when `model` is down.
    pub fallbacks: Vec<String>,
    pub prompt: String,
    /// The JSON Schema the reply must fit. The runner checks it either way.
    pub schema: Option<Value>,
    /// Whether the model should read the repository's instruction files.
    pub project_memory: bool,
    /// `ReadOnly` may not change files, and `ReadWrite` may not run commands.
    pub access: AgentPermissions,
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub text: String,
    /// Files the model changed, for later steps to see. A call that carries
    /// on an interrupted one lists that one's files too.
    pub files: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Report {
    pub passed: bool,
    pub output: String,
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum StepError {
    #[error("cancelled")]
    Cancelled,
    #[error("{message}")]
    Failed { class: String, message: String },
}

impl StepError {
    pub fn failed(class: &str, message: impl Into<String>) -> Self {
        Self::Failed {
            class: class.to_owned(),
            message: message.into(),
        }
    }

    /// A failure worth another attempt of the same step, such as a timeout.
    pub fn retry(message: impl Into<String>) -> Self {
        Self::failed(
            frontend_attractor::kinds::RETRY_REQUESTED_CLASS,
            message.into(),
        )
    }
}

/// Does the work of a run. A dropped call must stop its work.
#[async_trait]
pub trait Worker: Send + Sync {
    async fn ask(&self, ask: Ask) -> Result<Reply, StepError>;
    async fn check(&self, key: &str, check: Check) -> Result<Report, StepError>;
}

/// A workflow that was read and found runnable.
#[derive(Clone, Debug)]
pub struct Workflow {
    graph: Graph,
    children: Vec<Graph>,
    /// What the files ask for that has no effect here.
    pub warnings: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Finished {
    pub status: RunStatus,
    /// Every step that finished, in order.
    pub steps: Vec<String>,
    /// Why the last failed step failed.
    pub failure: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(transparent)]
    Host(#[from] HostError),
    #[error("the run's store failed: {0}")]
    Store(String),
    #[error("the run has no finished step named `{0}`")]
    NoSuchStep(String),
}

impl From<StoreError> for RunError {
    fn from(error: StoreError) -> Self {
        Self::Host(error.into())
    }
}

/// How the caller reaches a run while it is going.
#[derive(Clone, Default)]
pub struct Controls {
    /// Cancels the run.
    pub stop: CancellationToken,
    /// Pauses the run, or talks to or interrupts one of its agent steps. A
    /// pause is saved with the run and outlives a restart.
    pub live: ControlService,
}

/// Runs workflows against one store and one worker.
#[derive(Clone)]
pub struct Workflows {
    pub store: Arc<dyn RunStore>,
    pub worker: Arc<dyn Worker>,
    /// Answers `hexagon` steps.
    pub people: Arc<dyn Interviewer>,
}

impl Workflow {
    /// Reads a workflow file, or lists every reason it was refused. `files`
    /// holds what it refers to: prompts, imports and child workflows.
    pub fn read(
        file: &str,
        text: &str,
        files: &dyn FileSource,
        inputs: &[(&str, &str)],
    ) -> Result<Self, Vec<String>> {
        let inputs = inputs
            .iter()
            .fold(CompileInputs::new(), |all, (name, value)| {
                all.with_input(name, *value)
            });
        let Lowered {
            graph,
            children,
            diagnostics,
            ..
        } = registered()
            .check_source(file, text, files, None, &inputs)
            .map_err(|error| vec![error.to_string()])?;
        let Some(graph) = graph else {
            let errors = diagnostics.iter().filter(|problem| problem.is_error());
            return Err(errors.map(ToString::to_string).collect());
        };
        let mut refused = refused_settings(&graph);
        for node in std::iter::once(&graph)
            .chain(&children)
            .flat_map(|graph| &graph.nodes)
        {
            let problem = refusal(node.step.kind.as_str(), &node.step.config);
            let conditions = node.meta["edges"].as_object().into_iter().flatten();
            let unknown = conditions
                .filter_map(|(_, edge)| condition::parse(edge["condition"].as_str()?).ok())
                .filter_map(|condition| misread(&condition));
            let problems = problem.into_iter().chain(unknown);
            refused.extend(problems.map(|problem| format!("{}: {problem}", node.name)));
        }
        if refused.is_empty() {
            let mut warnings = ignored_settings(&graph);
            warnings.extend(unused_fallbacks(&graph, &children));
            warnings.extend(diagnostics.iter().map(ToString::to_string));
            Ok(Self {
                graph,
                children,
                warnings,
            })
        } else {
            Err(refused)
        }
    }

    /// Follows the workflow with no worker, person or cost. Every step
    /// succeeds and every question gets its first answer, as in Fabro's
    /// `--dry-run`.
    pub async fn dry_run(&self) -> Result<Finished, RunError> {
        let mut options = RunOptions::new(PathBuf::from(NOWHERE));
        options.run_key = Some(RunKey::new("dry-run"));
        let runtime = attractor_steps::register_stubs(Runtime::bare().step(NoopStep))
            .store(Arc::new(MemoryRunStore::new()))
            .step_logs(|_| Arc::new(NoLogs))
            .options(options);
        drive(runtime, self, false, Arc::new(Nobody), &Controls::default()).await
    }

    /// Stops a run after a step fails this many times for the same reason.
    #[must_use]
    pub fn with_repeat_limit(mut self, limit: NonZeroU32) -> Self {
        self.graph.policy.loop_restart_signature_limit = Some(limit);
        self
    }
}

/// Why a condition would not mean what it says. Petri accepts these, and the
/// test then never holds, so a loop that waits for it would not end.
fn misread(condition: &Condition) -> Option<String> {
    match condition {
        Condition::Clause(clause) => {
            let key = clause.key.strip_prefix("context.").unwrap_or(&clause.key);
            // Fabro's documentation says its engine fills these in. Neither
            // Petri nor Scarlett does.
            let filled_in = key.starts_with("internal.")
                || key.starts_with("graph.")
                || matches!(key, "current_node" | "failure_signature");
            if filled_in {
                let advice = "to limit a loop, use `max_visits`";
                return Some(format!("a condition can't read `{key}`; {advice}"));
            }
            let brackets = key.contains(['(', ')']);
            brackets.then(|| format!("a condition can't have brackets, as in `{key}`"))
        }
        Condition::Not(inner) => misread(inner),
        Condition::And(all) | Condition::Or(all) => all.iter().find_map(misread),
    }
}

/// What the settings files ask for that only the caller may decide.
fn refused_settings(graph: &Graph) -> Vec<String> {
    let launch = |field: &str| {
        let launch = graph.params.get("fabro.launch");
        launch.is_some_and(|launch| launch[field] == true)
    };
    let mut refused = Vec::new();
    if launch("dry_run") {
        refused.push("`run.execution.mode`: the caller chooses a dry run".into());
    }
    if launch("auto_approve") {
        refused.push("`run.execution.approval`: a workflow can't approve its own questions".into());
    }
    let env = graph.params.get("fabro.environment");
    if env.is_some_and(|environment| is_set(&environment["env"])) {
        refused.push("`run.environment.env`: a workflow can't set variables in the sandbox".into());
    }
    refused
}

/// What the settings files ask for that Scarlett always decides itself.
fn ignored_settings(graph: &Graph) -> Vec<String> {
    let mut ignored = Vec::new();
    if graph.params.contains_key("fabro.environment") {
        ignored.push("`run.environment` is ignored: Scarlett chooses the sandbox".into());
    }
    let clone = graph
        .params
        .get("fabro.launch")
        .map(|launch| &launch["clone"]);
    if clone.is_some_and(|clone| clone["enabled"] == false || clone["depth"] != 100) {
        ignored.push("`run.clone` is ignored: Scarlett makes the checkout".into());
    }
    ignored
}

/// Fallbacks are looked up by the exact name a step gives its model.
fn unused_fallbacks(graph: &Graph, children: &[Graph]) -> Option<String> {
    let nodes = || {
        std::iter::once(graph)
            .chain(children)
            .flat_map(|graph| &graph.nodes)
    };
    let chains = nodes().find_map(|node| node.step.config.get("fallbacks")?.as_object())?;
    let asked = |model: &str| nodes().any(|node| node.step.config["model"] == model);
    let unused: Vec<_> = chains.keys().filter(|model| !asked(model)).collect();
    let warning = format!("`run.model.fallbacks` names models no step uses: {unused:?}");
    (!unused.is_empty()).then_some(warning)
}

/// What a step that asks a model may set. Anything else is refused, so a
/// setting is never dropped without a word.
const MODEL_SETTINGS: &[&str] = &[
    "branch",
    "branch_results",
    "classes",
    "default_fidelity",
    "default_thread",
    "fallbacks",
    "fidelity",
    "goal",
    "incoming",
    "item_data",
    "kv",
    "max_tokens",
    "model",
    "node",
    "nodes",
    "on_failure",
    "on_retries_exhausted",
    "output_retries",
    "output_schema",
    "permissions",
    "project_memory",
    "prompt",
    "provider",
    "reasoning_effort",
    "routes",
    "sources",
    "speed",
    "stages",
    "thread_id",
    // The reader writes these itself. A workflow can't change them, except
    // for `timeout_ms`, which the engine enforces.
    "compaction",
    "fork",
    "fork_permissions",
    "kind",
    "label",
    "subagents",
    "timeout_ms",
];

const SCRIPT_SETTINGS: &[&str] = &[
    "goal",
    "kv",
    "label",
    "language",
    "node",
    "on_failure",
    "on_retries_exhausted",
    "routes",
    "script",
    "timeout_ms",
];

/// Why a step can't run here, for settings Fabro has and Scarlett does not.
fn refusal(kind: &str, config: &Value) -> Option<String> {
    let known = match kind {
        "attractor/command" => SCRIPT_SETTINGS,
        "attractor/agent" | "attractor/prompt" => MODEL_SETTINGS,
        _ if is_set(&config["hooks"]) => return Some("`run.hooks` is not supported".into()),
        _ => return None,
    };
    if config["backend"] == "acp" || is_set(&config["mcps"]) {
        return Some("outside agents and MCP servers are not supported".into());
    }
    let unknown = config.as_object()?.iter().find(|(key, value)| {
        let settled = matches!(key.as_str(), "backend" | "mcps");
        !settled && !known.contains(&key.as_str()) && is_set(value)
    });
    if let Some((key, _)) = unknown {
        return Some(format!("`{key}` is not supported on this step"));
    }
    if kind != "attractor/command" {
        return Contract::from_config(config.get("output_schema")).err();
    }
    if config["language"] != "shell" {
        return Some("`language` is not supported".into());
    }
    Check::parse(config["script"].as_str().unwrap_or_default()).err()
}

fn is_set(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        _ => true,
    }
}

/// Every step kind a workflow can use, with no worker behind them.
fn registered() -> Runtime {
    Runtime::bare()
        .frontend(Fabro::new())
        .step(steps::AgentStep)
        .step(steps::PromptStep)
        .step(steps::CommandStep)
        .step(steps::StageStep)
        .step(HumanStep)
        .step(WaitStep)
        .step(ForkStep)
        .step(BranchStep)
        .step(FanInStep)
        .step(WorkflowStep)
        .step(NoopStep)
}

/// Petri keeps a text log for each step. The run's store already has it.
#[derive(Debug)]
struct NoLogs;

#[async_trait]
impl StepLogStore for NoLogs {
    async fn append(&self, _: &str, _: LogStream, _: &str) -> io::Result<()> {
        Ok(())
    }
}

/// Petri wants a directory, but nothing here writes to one.
const NOWHERE: &str = "/nonexistent/scarlett-workflow";

/// Never answers. A dry run asks nobody.
struct Nobody;

#[async_trait]
impl Interviewer for Nobody {
    async fn reply(&self, _: InterviewRequest, cancel: CancellationToken) -> InterviewReply {
        cancel.cancelled().await;
        InterviewReply::Cancelled
    }
}

impl Workflows {
    /// Starts `run`, or continues it if it already started.
    pub async fn run(
        &self,
        run: &str,
        workflow: &Workflow,
        controls: &Controls,
    ) -> Result<Finished, RunError> {
        let logs = match self.store.open(&RunKey::new(run), Access::Read).await {
            Ok(logs) => stored_root_graph(&*logs).await?,
            Err(StoreError::NotFound { .. }) => None,
            Err(error) => return Err(error.into()),
        };
        // A run keeps the workflow it started with.
        match logs {
            Some(_) => self.resume(run, controls).await,
            None => self.drive(run, workflow, false, controls).await,
        }
    }

    /// Continues a run from its own saved workflow. The current file may have
    /// changed since; the run doesn't notice.
    pub async fn resume(&self, run: &str, controls: &Controls) -> Result<Finished, RunError> {
        let logs = self.store.open(&RunKey::new(run), Access::Read).await?;
        let graph = stored_root_graph(&*logs)
            .await?
            .ok_or(HostError::NotStarted)?;
        let workflow = Workflow {
            graph,
            children: Vec::new(),
            warnings: Vec::new(),
        };
        self.drive(run, &workflow, true, controls).await
    }

    /// Everything the store holds about a run, checked by replaying it.
    pub async fn inspect(&self, run: &str) -> Result<RunInspection, RunError> {
        let logs = self.store.open(&RunKey::new(run), Access::Read).await?;
        inspect_run(&*logs)
            .await
            .map_err(|error| RunError::Store(error.to_string()))
    }

    /// Copies `source` up to the last time `step` ran, and leaves the copy
    /// ready to run that step again. The source does not change.
    pub async fn fork(&self, source: &str, step: &str, copy: &str) -> Result<(), RunError> {
        let logs = self.store.open(&RunKey::new(source), Access::Read).await?;
        let graph = stored_root_graph(&*logs)
            .await?
            .ok_or(HostError::NotStarted)?;
        let state = stored_state(&*logs).await?;
        let missing = || RunError::NoSuchStep(step.to_owned());
        let execution = *state
            .invocations
            .get(&InvocationId::ROOT)
            .and_then(|root| root.executions.last())
            .ok_or_else(missing)?;
        let log = read_execution_log(&*logs, execution)
            .await
            .map_err(|error| RunError::Store(error.to_string()))?
            .log;
        let replayed = engine::verify_replay(graph, &log).map_err(HostError::from)?;
        let firing = replayed
            .history()
            .iter()
            .rev()
            .find(|record| record.name == step)
            .ok_or_else(missing)?
            .firing;
        let position = ForkPosition { execution, firing };
        let options = ForkOptions { rerun_last: true };
        fork_from(&self.runtime(copy, false), &*logs, position, options).await?;
        values::copy(&*self.store, &*logs, &RunKey::new(copy)).await
    }

    fn runtime(&self, run: &str, resumed: bool) -> Runtime {
        let mut options = RunOptions::new(PathBuf::from(NOWHERE));
        options.run_key = Some(RunKey::new(run));
        let values = Arc::new(values::Values::new(self.store.clone()));
        registered()
            .store(values.clone())
            .capability(OutputStore(values))
            .step_logs(|_| Arc::new(NoLogs))
            .capability(steps::Host {
                run: run.to_owned(),
                worker: self.worker.clone(),
                threads: threads::Threads::new(resumed),
            })
            .options(options)
    }

    async fn drive(
        &self,
        run: &str,
        workflow: &Workflow,
        saved: bool,
        controls: &Controls,
    ) -> Result<Finished, RunError> {
        let runtime = self
            .runtime(run, saved)
            .capability(controls.live.turns())
            .hooks(controls.live.hooks(None));
        drive(runtime, workflow, saved, self.people.clone(), controls).await
    }
}

/// Ends every open question if the caller drops the run partway.
struct HangUp(InterviewDispatcher);

impl Drop for HangUp {
    fn drop(&mut self) {
        let people = self.0.clone();
        if let Ok(tokio) = Handle::try_current() {
            tokio.spawn(async move { people.shutdown().await });
        }
    }
}

/// Runs `workflow`, or continues the run `runtime` has stored.
async fn drive(
    runtime: Runtime,
    workflow: &Workflow,
    saved: bool,
    people: Arc<dyn Interviewer>,
    controls: &Controls,
) -> Result<Finished, RunError> {
    let watchdog = workflow.graph.policy.stall_timeout.map(StallWatchdog::new);
    let people = InterviewDispatcher::new(people);
    let _hang_up = HangUp(people.clone());
    let mut observers: Vec<Arc<dyn ExecutionObserver>> =
        vec![Arc::new(people.clone()), Arc::new(controls.live.clone())];
    if let Some(watchdog) = &watchdog {
        observers.push(Arc::new(watchdog.clone()));
    }
    let mut watching = None;
    let mut stopping = None;
    let start = |handle: execution::CoordinatorHandle, secrets| {
        people.wire(handle.clone(), secrets);
        controls.live.wire(handle.clone());
        watching = watchdog
            .as_ref()
            .map(|watchdog| watchdog.start(handle.clone()));
        let stop = controls.stop.clone();
        stopping = Some(AbortOnDropHandle::new(tokio::spawn(async move {
            stop.cancelled().await;
            handle.cancel_root();
        })));
    };
    let middleware: Vec<Arc<dyn Middleware>> = Vec::new();
    let report = if saved {
        host::resume_configured(&runtime, middleware, observers, start).await
    } else {
        let mut run = HostRun::new(workflow.graph.clone()).with_children(workflow.children.clone());
        run.observers = observers;
        host::run_configured(&runtime, run, start).await
    };
    drop(stopping);
    if let Some(watching) = watching {
        watching.stop().await;
    }
    people.shutdown().await;
    let report = report?;
    if let Some(failure) = report.store_failure {
        return Err(RunError::Store(failure));
    }
    let history = report.state.history();
    Ok(Finished {
        status: report.status,
        steps: history
            .iter()
            .map(|record| record.name.to_string())
            .filter(|name| name != GOAL_CHECK_NODE)
            .collect(),
        failure: history
            .iter()
            .rev()
            .find_map(|record| match &record.outcome.status {
                ir::Status::Failure(info) => Some(info.message.clone()),
                _ => None,
            }),
    })
}
