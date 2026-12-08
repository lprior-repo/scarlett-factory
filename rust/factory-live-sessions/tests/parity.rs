//! Replays the captured `@mastra/factory` fixtures in `parity/` and compares every
//! output exactly. The capture script is recorded in `rust/MAP.md`.

use std::cell::RefCell;
use std::convert::Infallible;
use std::error::Error;
use std::fmt;
use std::path::PathBuf;

use factory_live_sessions::live_sessions::{
    LiveEvent, LiveSession, LiveSessions, Parked, PendingSuspension,
};
use factory_live_sessions::org_seed::{
    OrgState, OrgUpdates, SessionOrgStore, has_resolved_org, plan_org_seed,
    read_request_context_org_id, seed_session_org,
};
use factory_live_sessions::session_sandbox::{
    CommandOutput, SandboxError, SandboxHandle, SandboxSpec, SessionEntry, SessionSandboxes,
    session_layout,
};
use factory_live_sessions::session_setup::{
    EnvironmentRepo, EnvironmentSpec, environment_setup_gates, session_setup_gate,
};
use serde_json::{Map, Value, json};

type TestResult = Result<(), Box<dyn Error>>;

fn load(name: &str) -> Result<Value, Box<dyn Error>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("parity")
        .join(name);
    Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
}

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    value
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("fixture missing array `{key}`").into())
}

/// Keep only the keys the capture recorded for this step, recursively. A capture omits
/// keys a step never produced, so the replay compares exactly those.
fn project(actual: &Value, expected: &Value) -> Value {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            let mut out = Map::new();
            for key in expected.keys() {
                if let Some(value) = actual.get(key) {
                    out.insert(key.clone(), project(value, &expected[key]));
                }
            }
            Value::Object(out)
        }
        _ => actual.clone(),
    }
}

#[derive(Debug)]
struct FakeError;

impl fmt::Display for FakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "fake runner error")
    }
}

impl Error for FakeError {}

/// A sandbox whose command responses come from the capture's `responses` table: the
/// first whose `contains` text appears in the command decides exit code and stdout.
struct FakeSandbox {
    spec: SandboxSpec,
    responses: Vec<(&'static str, CommandOutput)>,
    commands: RefCell<Vec<String>>,
}

impl FakeSandbox {
    fn new(id: &str, provider: &str, working_directory: Option<&str>) -> Self {
        Self {
            spec: SandboxSpec {
                id: id.to_owned(),
                provider: provider.to_owned(),
                working_directory: working_directory.map(str::to_owned),
            },
            responses: Vec::new(),
            commands: RefCell::new(Vec::new()),
        }
    }

    fn respond(mut self, contains: &'static str, stdout: &str, exit_code: i32) -> Self {
        let output = CommandOutput {
            stdout: stdout.to_owned(),
            stderr: String::new(),
            exit_code,
        };
        self.responses.push((contains, output));
        self
    }

    fn recorded(&self) -> Vec<String> {
        self.commands.borrow().clone()
    }
}

impl SandboxHandle for FakeSandbox {
    type Error = FakeError;

    fn spec(&self) -> &SandboxSpec {
        &self.spec
    }

    fn execute(&self, command: &str) -> Result<CommandOutput, FakeError> {
        self.commands.borrow_mut().push(command.to_owned());
        let output = self
            .responses
            .iter()
            .find(|(contains, _)| command.contains(contains))
            .map(|(_, output)| output.clone())
            .unwrap_or(CommandOutput {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: 0,
            });
        Ok(output)
    }
}

fn layout_json(entry: &SessionEntry) -> Value {
    match session_layout(entry) {
        None => Value::Null,
        Some(layout) => json!({
            "root": layout.root,
            "repos": layout.repos.iter().map(|repo| json!({
                "slug": repo.slug, "dir": repo.dir, "prefix": repo.prefix,
            })).collect::<Vec<_>>(),
        }),
    }
}

fn repo(slug: &str, setup: Option<&str>) -> EnvironmentRepo {
    EnvironmentRepo {
        slug: slug.to_owned(),
        setup_command: setup.map(str::to_owned),
    }
}

/// The hook a capture scenario installed, with the setup-command inputs it passed.
enum Hook {
    Single(&'static str),
    Environment(EnvironmentSpec),
}

/// Run one hook the way the capture's recording `run` callback saw it: the single-repo
/// hook records `{setupDone, workdir}`, the environment hook `{root, repos, workspace}`.
fn run_hook(
    hook: &Hook,
    sandboxes: &mut SessionSandboxes,
    name: &str,
    sandbox: &FakeSandbox,
    repo_full_name: &str,
) -> Result<Value, SandboxError<FakeError>> {
    match hook {
        Hook::Single(setup) => {
            let gate = session_setup_gate(sandboxes, name, sandbox, repo_full_name, Some(setup))?;
            Ok(json!([{"setupDone": gate.setup_done, "workdir": gate.workdir}]))
        }
        Hook::Environment(environment) => {
            let gates =
                environment_setup_gates(sandboxes, name, sandbox, repo_full_name, environment)?;
            let repos: Vec<Value> = gates
                .repos
                .iter()
                .map(|repo| {
                    json!({
                        "slug": repo.slug,
                        "dir": repo.dir,
                        "setupDone": repo.setup_done,
                        "failedInBuild": repo.failed_in_build,
                    })
                })
                .collect();
            let workspace = json!({"setupDone": gates.workspace.setup_done});
            Ok(json!([{"root": gates.root, "repos": repos, "workspace": workspace}]))
        }
    }
}

struct Scenario {
    name: &'static str,
    sandbox: FakeSandbox,
    repo_full_name: &'static str,
    repos: Option<Vec<String>>,
    hook: Option<Hook>,
}

/// Run one scenario in the capture's order: memo, layout, resolve, then the hook.
fn run_scenario(scenario: &Scenario) -> Result<Value, Box<dyn Error>> {
    let name = scenario.name;
    let sandbox = &scenario.sandbox;
    let mut sandboxes = SessionSandboxes::new();
    let repos = scenario.repos.clone();
    let entry = sandboxes.get_or_construct(
        name,
        scenario.repo_full_name,
        || sandbox.spec.clone(),
        repos,
    )?;
    let mut out = Map::new();
    out.insert("name".into(), json!(name));
    out.insert("memoWorkdir".into(), json!(entry.workdir));
    out.insert("layout".into(), layout_json(entry));
    match sandboxes.resolve_session_workdir(name, sandbox, scenario.repo_full_name) {
        Ok(workdir) => out.insert("workdir".into(), json!(workdir)),
        Err(error) => out.insert("error".into(), json!(error.to_string())),
    };
    if let Some(hook) = &scenario.hook {
        let runs = run_hook(hook, &mut sandboxes, name, sandbox, scenario.repo_full_name)?;
        out.insert("hookRuns".into(), runs);
        out.insert("hookCommands".into(), json!(sandbox.recorded()));
    }
    out.insert("commands".into(), json!(sandbox.recorded()));
    Ok(Value::Object(out))
}

fn scenarios() -> Vec<Scenario> {
    let plain = |name, sandbox, repo_full_name| Scenario {
        name,
        sandbox,
        repo_full_name,
        repos: None,
        hook: None,
    };
    let mut all = plain_scenarios(&plain);
    all.extend(environment_scenarios());
    all
}

fn plain_scenarios(
    plain: &dyn Fn(&'static str, FakeSandbox, &'static str) -> Scenario,
) -> Vec<Scenario> {
    let widget = "acme/widget";
    vec![
        plain(
            "local-single",
            FakeSandbox::new("s1", "local", Some("/root/wd/")),
            widget,
        ),
        plain("local-no-wd", FakeSandbox::new("s2", "local", None), widget),
        plain(
            "e2b-absolute",
            FakeSandbox::new("s3", "e2b", Some("/home/user/work//")),
            "acme/Widget.io",
        ),
        plain(
            "e2b-relative",
            FakeSandbox::new("s4", "e2b", Some("work")),
            widget,
        ),
        plain(
            "e2b-probe",
            FakeSandbox::new("s5", "e2b", None).respond("pwd", "warning\n/home/user\n", 0),
            widget,
        ),
        plain(
            "e2b-probe-bad",
            FakeSandbox::new("s6", "e2b", None).respond("pwd", "relative\n", 0),
            widget,
        ),
        Scenario {
            name: "multi-repo-own-second",
            sandbox: FakeSandbox::new("s7", "local", Some("/srv/ws/widget")),
            repo_full_name: "acme/api",
            repos: Some(vec!["acme/widget".into(), "acme/api".into()]),
            hook: None,
        },
        Scenario {
            name: "multi-repo-lower-own",
            sandbox: FakeSandbox::new("s8", "local", Some("/srv/ws/Widget")),
            repo_full_name: widget,
            repos: Some(vec!["acme/api".into(), "ACME/widget".into()]),
            hook: None,
        },
        Scenario {
            name: "single-setup-marker-missing",
            sandbox: FakeSandbox::new("s9", "local", Some("/srv/ws/widget"))
                .respond("test -d", "", 1),
            repo_full_name: widget,
            repos: None,
            hook: Some(Hook::Single("npm ci && echo 'done'")),
        },
        Scenario {
            name: "single-setup-marker-match",
            sandbox: FakeSandbox::new("s10", "local", Some("/srv/ws/widget"))
                .respond("test -d", "", 0),
            repo_full_name: widget,
            repos: None,
            hook: Some(Hook::Single("npm ci")),
        },
        Scenario {
            name: "single-no-setup",
            sandbox: FakeSandbox::new("s11", "local", Some("/srv/ws/widget")),
            repo_full_name: widget,
            repos: None,
            hook: Some(Hook::Single("   ")),
        },
    ]
}

fn environment_scenarios() -> Vec<Scenario> {
    let widget = "acme/widget";
    vec![
        Scenario {
            name: "env-two-repos",
            sandbox: FakeSandbox::new("s12", "local", Some("/srv/ws/widget"))
                .respond("\"/srv/ws/widget/widget/.git\"", "", 1)
                .respond("\"/srv/ws/widget/api/.git\"", "", 3)
                .respond("workspace-setup", "", 1),
            repo_full_name: widget,
            repos: None,
            hook: Some(Hook::Environment(EnvironmentSpec {
                workspace_setup_command: Some("pnpm i".into()),
                repos: vec![
                    repo("acme/widget", Some("make")),
                    repo("acme/api", Some("cargo fetch")),
                    repo("acme/none", None),
                ],
            })),
        },
        Scenario {
            name: "env-markers-match",
            sandbox: FakeSandbox::new("s13", "local", Some("/srv/ws/widget"))
                .respond("test -d", "", 0),
            repo_full_name: widget,
            repos: None,
            hook: Some(Hook::Environment(EnvironmentSpec {
                workspace_setup_command: None,
                repos: vec![repo("acme/widget", Some("make"))],
            })),
        },
    ]
}

#[test]
fn session_sandbox_scenarios_match_capture() -> TestResult {
    let fixture = load("session_sandbox.json")?;
    let expected = array(&fixture, "scenarios")?;
    let scenarios = scenarios();
    assert_eq!(expected.len(), scenarios.len());
    for (case, scenario) in expected.iter().zip(&scenarios) {
        let actual = run_scenario(scenario)?;
        assert_eq!(actual, *case, "scenario {}", scenario.name);
    }
    Ok(())
}

/// A materialized session for the registry replay: its state is set by the step driver.
struct FakeLive {
    id: String,
    running: bool,
    thread: Option<String>,
    project: Option<String>,
    pending: Vec<PendingSuspension>,
}

impl FakeLive {
    fn new(id: &str, thread: &str, project: &str) -> Self {
        Self {
            id: id.to_owned(),
            running: false,
            thread: Some(thread.to_owned()),
            project: Some(project.to_owned()),
            pending: Vec::new(),
        }
    }

    fn suspend(&mut self, tool_call_id: &str, tool_name: &str) {
        self.pending.push(PendingSuspension {
            tool_call_id: tool_call_id.to_owned(),
            tool_name: tool_name.to_owned(),
        });
    }

    fn resolve(&mut self, tool_call_id: &str) {
        self.pending
            .retain(|pending| pending.tool_call_id != tool_call_id);
    }
}

impl LiveSession for FakeLive {
    fn id(&self) -> &str {
        &self.id
    }
    fn is_running(&self) -> bool {
        self.running
    }
    fn thread_id(&self) -> Option<String> {
        self.thread.clone()
    }
    fn project_id(&self) -> Option<String> {
        self.project.clone()
    }
    fn workspace_root(&self) -> Option<WorkspaceRoot> {
        None
    }
    fn pending_suspensions(&self) -> Vec<PendingSuspension> {
        self.pending.clone()
    }
}

fn parked_json(parked: Option<Parked>) -> Value {
    match parked {
        None => Value::Null,
        Some(run) => json!({"toolName": run.tool_name, "suspendedAt": run.suspended_at}),
    }
}

/// The full registry state the capture recorded at each step, before per-step projection.
fn snapshot(registry: &LiveSessions<FakeLive>, label: &str, notify: bool) -> Value {
    let parked_in: Vec<Value> = registry
        .parked_in("p1")
        .into_iter()
        .map(|entry| json!({"sessionId": entry.session_id, "run": parked_json(Some(entry.run))}))
        .collect();
    json!({
        "label": label,
        "notify": notify,
        "parked": {"a": parked_json(registry.parked("a")), "b": parked_json(registry.parked("b"))},
        "running": {"a": registry.is_running("a"), "b": registry.is_running("b")},
        "onThread": {
            "t1": registry.session_on_thread("t1"),
            "t2": registry.session_on_thread("t2"),
            "t3": registry.session_on_thread("t3"),
        },
        "parkedInP": parked_in,
    })
}

fn event_for(kind: &str) -> LiveEvent {
    match kind {
        "agent_end_suspended" => LiveEvent::AgentEnd { suspended: true },
        "agent_end_complete" => LiveEvent::AgentEnd { suspended: false },
        "thread_changed" => LiveEvent::RunMayHaveChanged,
        _ => LiveEvent::Other,
    }
}

/// Drive the capture's step sequence over two sessions in project `p1`.
fn live_steps() -> Vec<Value> {
    let mut registry = LiveSessions::new();
    registry.track(FakeLive::new("a", "t1", "p1"), 1000);
    registry.track(FakeLive::new("b", "t2", "p1"), 1100);
    let mut steps = Vec::new();
    let mut step = |registry: &LiveSessions<FakeLive>, label: &str, notify: bool| {
        steps.push(snapshot(registry, label, notify));
    };
    if let Some(a) = registry.session_mut("a") {
        a.running = true;
        a.suspend("c1", "askUser");
    }
    let notify = registry.on_event(
        "a",
        &LiveEvent::ToolSuspended {
            tool_call_id: "c1".into(),
        },
        2000,
    );
    step(&registry, "tool_suspended c1 at 2000", notify);
    if let Some(a) = registry.session_mut("a") {
        a.suspend("c0", "approve");
    }
    let notify = registry.on_event(
        "a",
        &LiveEvent::ToolSuspended {
            tool_call_id: "c0".into(),
        },
        2000,
    );
    step(&registry, "tool_suspended c0 same ms", notify);
    let notify = registry.on_event("a", &event_for("message_update"), 2500);
    step(&registry, "message_update ignored", notify);
    let notify = registry.on_event("a", &event_for("agent_end_suspended"), 2600);
    step(&registry, "agent_end suspended", notify);
    if let Some(a) = registry.session_mut("a") {
        a.resolve("c0");
    }
    let notify = registry.on_event(
        "a",
        &LiveEvent::ToolSuspensionCancelled {
            tool_call_id: "c0".into(),
        },
        2700,
    );
    step(&registry, "tool_suspension_cancelled c0", notify);
    if let Some(a) = registry.session_mut("a") {
        a.pending.clear();
        a.running = false;
    }
    let notify = registry.on_event("a", &event_for("agent_end_complete"), 3000);
    step(&registry, "agent_end done", notify);
    if let Some(a) = registry.session_mut("a") {
        a.thread = Some("t3".into());
    }
    let notify = registry.on_event("a", &event_for("thread_changed"), 3100);
    step(&registry, "thread_changed", notify);
    let notify = registry.on_event("b", &event_for("text_delta"), 3200);
    step(&registry, "text_delta ignored", notify);
    if let Some(b) = registry.session_mut("b") {
        b.suspend("z", "q");
    }
    let notify = registry.on_event(
        "b",
        &LiveEvent::ToolSuspended {
            tool_call_id: "z".into(),
        },
        3300,
    );
    step(&registry, "b suspended, seen-at fallback unused", notify);
    registry.untrack("b");
    // The host notifies run listeners on every session deletion, tracked or not.
    step(&registry, "deleted b", true);
    steps
}

#[test]
fn live_session_steps_match_capture() -> TestResult {
    let fixture = load("live_sessions.json")?;
    let expected = array(&fixture, "steps")?;
    let actual = live_steps();
    assert_eq!(actual.len(), expected.len());
    for (case, step) in expected.iter().zip(&actual) {
        assert_eq!(project(step, case), *case, "step {}", case["label"]);
    }
    Ok(())
}

/// Parse a capture `state` object into the seed's org state.
fn org_state(value: &Value) -> OrgState {
    OrgState {
        factory_org_id: value
            .get("factoryOrgId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        factory_org_unresolved: value.get("factoryOrgUnresolved").and_then(Value::as_bool),
    }
}

fn updates_json(updates: &OrgUpdates) -> Value {
    let mut out = Map::new();
    if let Some(id) = &updates.factory_org_id {
        out.insert("factoryOrgId".into(), json!(id));
    }
    if let Some(unresolved) = updates.factory_org_unresolved {
        out.insert("factoryOrgUnresolved".into(), json!(unresolved));
    }
    Value::Object(out)
}

/// A session org store that records every write the seed makes.
struct OrgStore {
    state: OrgState,
    sets: Vec<Value>,
}

impl SessionOrgStore for OrgStore {
    type Error = Infallible;

    fn read_org_state(&self) -> Result<OrgState, Infallible> {
        Ok(self.state.clone())
    }

    fn write_org_state(&mut self, updates: &OrgUpdates) -> Result<(), Infallible> {
        self.sets.push(updates_json(updates));
        Ok(())
    }
}

#[test]
fn org_seed_matches_capture() -> TestResult {
    let fixture = load("org_seed.json")?;
    for case in array(&fixture, "readOrg")? {
        let user = match &case["requestContextUser"] {
            Value::String(text) if text == "absent" => None,
            other => Some(other),
        };
        assert_eq!(json!(read_request_context_org_id(user)), case["readOrgId"]);
    }
    for case in array(&fixture, "hasResolved")? {
        let org = case["orgId"].as_str();
        assert_eq!(json!(has_resolved_org(org)), case["hasResolved"]);
    }
    for case in array(&fixture, "seed")? {
        let mut store = OrgStore {
            state: org_state(&case["state"]),
            sets: Vec::new(),
        };
        let org = case["orgId"].as_str();
        seed_session_org(&mut store, org)?;
        assert_eq!(json!(store.sets), case["sets"], "seed {}", case["state"]);
        assert_eq!(
            plan_org_seed(&org_state(&case["state"]), org).is_some(),
            !store.sets.is_empty()
        );
    }
    Ok(())
}
