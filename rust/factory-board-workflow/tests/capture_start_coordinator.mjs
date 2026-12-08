// Captures the REAL FactoryStartCoordinator (@mastra/factory dist/rules/start-coordinator.js)
// running against recording fakes, and writes tests/fixtures/start_coordinator_capture.json.
//
//   MASTRA_LAB=<dir containing node_modules/@mastra/factory> node capture_start_coordinator.mjs [out.json]
//
// Every port call (sourceControl.*, storage.*, controller.*, session.*, credentials.*, boards.*,
// boardEngine.*, console.warn/error) is journaled in call order WITH its arguments and its
// return or throw. Only the real JS decides what is called; the fakes answer from a scenario
// "world". The fixture keeps, per scenario: the constructor-time config, the clock, the
// request exactly as passed to prepare(), the journal, and the outcome.
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";

const LAB = process.env.MASTRA_LAB ?? `${process.env.HOME}/.cache/scarlett-VelvetIntegrate-lab`;
const PKG = `${LAB}/node_modules/@mastra/factory`;
const DIST = `${PKG}/dist`;
const req = createRequire(`${PKG}/package.json`);
const { FactoryStartCoordinator } = await import(`${DIST}/rules/start-coordinator.js`);
const { registerTenantCredentialResolver, resetTenantCredentialResolverForTests } = await import(
  `${DIST}/routes/tenant-credentials.js`
);
const { SourceControlConnectionNotFoundError } = await import(
  `${DIST}/storage/domains/source-control/base.js`
);
const { createBoardRegistry } = await import(`${DIST}/boards/registry.js`);
const { toBoardSource } = await import(`${DIST}/boards/project-boards.js`);
const { RequestContext } = await import(req.resolve("@mastra/core/request-context"));
const version = JSON.parse(readFileSync(`${PKG}/package.json`, "utf8")).version;

const NOW_MS = 1_800_000_000_000;
Date.now = () => NOW_MS;

const errorView = (e) => ({ name: e.name, message: e.message });
const snap = (x) =>
  x === undefined || typeof x === "function"
    ? undefined
    : JSON.parse(JSON.stringify(x, (_k, v) => (v instanceof Error ? errorView(v) : v)));
const clone = (x) => (x === undefined ? undefined : JSON.parse(JSON.stringify(x)));
const iso = (s) => new Date(s);

// ---------------------------------------------------------------- world ----

const T0 = "2024-01-01T00:00:00.000Z";
const T1 = "2024-02-01T00:00:00.000Z";
const link = (id, repositoryId, extra = {}) => ({
  id,
  connectionId: "conn-1",
  repositoryId,
  inEnvironment: true,
  position: 0,
  createdAt: T0,
  ...extra,
});
const repo = (id, externalId, slug) => ({ id, externalId, slug, defaultBranch: "main" });

function baseWorld() {
  return {
    session: {
      sessionId: "session-test",
      orgId: "org-1",
      userId: "user-1",
      projectRepositoryId: "repo-1",
      branch: "main",
    },
    links: { "repo-1": link("repo-1", "gh-1") },
    connections: {
      "conn-1": {
        id: "conn-1",
        integrationId: "github",
        factoryProjectId: "project-123",
        createdByUserId: "user-1",
      },
    },
    repositories: { "gh-1": repo("gh-1", "111", "acme/app") },
    project: { id: "project-123", orgId: "org-1", modelScope: "user" },
    userDefault: { modelId: "user-model" },
    storedItem: undefined,
    intakeConfig: undefined,
    thread: null,
    state: {},
    modeDefault: "mode-default",
    credentials: [],
    prepared: {
      item: { id: "item-1", revision: 1, stages: ["build"], metadata: null },
      binding: { id: "binding-1" },
      pendingStart: { status: "pending" },
      replayed: false,
    },
    transition: { status: "accepted", revision: 2 },
    boards: createBoardRegistry(),
    fail: {},
  };
}

function baseConfig() {
  return {
    sourceControl: { kind: "factory", integrationId: "github" },
    hasProjects: false,
    hasModelDefaults: false,
    hasIntake: true,
    hasBoardEngine: true,
    hasBoards: false,
    contextModels: null,
    credentials: { registered: true, deploymentProviders: [] },
  };
}

function baseInput() {
  return {
    orgId: "org-1",
    userId: "user-1",
    factoryProjectId: "project-123",
    sessionId: "session-test",
    workItem: { role: "develop", input: { metadata: null } },
    modelScope: "project",
    defaultModelId: "claude-3-sonnet",
    threadTitle: "Test thread",
    kickoffKey: "kickoff-1",
    destinationStage: null,
    startedBy: null,
    requestContext: null,
  };
}

// --------------------------------------------------------------- runner ----

function makeFakes(world, config, cur) {
  function shape(args) {
    return args.length === 1 ? snap(args[0]) : snap(args);
  }
  function port(name, impl, view = (a) => a, retView = (r) => r) {
    return (...args) => {
      const entry = { name, args: shape(view(args)) };
      cur.journal.push(entry);
      const n = (cur.counts.get(name) ?? 0) + 1;
      cur.counts.set(name, n);
      const spec = world.fail[name];
      try {
        if (spec && (spec.on === undefined || spec.on.includes(n))) {
          const e = spec.error.name === "SourceControlConnectionNotFoundError"
            ? new SourceControlConnectionNotFoundError()
            : Object.assign(new Error(spec.error.message), { name: spec.error.name ?? "Error" });
          throw e;
        }
        const ret = impl(...args);
        if (ret !== undefined) entry.ret = snap(retView(ret));
        return ret;
      } catch (e) {
        entry.throw = errorView(e);
        delete entry.ret;
        throw e;
      }
    };
  }
  const aport = (name, impl, view, retView) => {
    const p = port(name, impl, view, retView);
    return async (...args) => p(...args);
  };
  const withDates = (row) => ({ ...row, createdAt: iso(row.createdAt) });

  const sourceControl = {
    integrationId: config.sourceControl.integrationId,
    sessions: { getBySessionId: aport("sourceControl.sessions.getBySessionId", () => world.session) },
    projectRepositories: {
      get: aport("sourceControl.projectRepositories.get", ({ id }) => world.links[id] ?? null),
      list: aport("sourceControl.projectRepositories.list", ({ connectionId }) =>
        Object.values(world.links).filter((l) => l.connectionId === connectionId && !(world.hiddenLinks ?? []).includes(l.id))),
      listByProject: aport("sourceControl.projectRepositories.listByProject", () =>
        Object.values(world.links).map(withDates)),
    },
    connections: {
      get: aport("sourceControl.connections.get", ({ id }) => world.connections[id] ?? null),
      list: aport("sourceControl.connections.list", () => world.connectionList ?? Object.values(world.connections)),
    },
    repositories: {
      get: aport("sourceControl.repositories.get", ({ id }) => world.repositories[id] ?? null),
    },
  };

  const state = clone(world.state);
  const session = {
    state: {
      get: port("session.state.get", () => state),
      set: aport("session.state.set", (patch) => Object.assign(state, clone(patch)) && undefined),
    },
    mode: { resolve: port("session.mode.resolve", () => ({ defaultModelId: world.modeDefault })) },
    model: { switch: aport("session.model.switch", () => undefined) },
    subagents: { model: { set: aport("session.subagents.model.set", () => undefined) } },
    permissions: { setForTool: aport("session.permissions.setForTool", () => undefined) },
    thread: {
      requireId: port("session.thread.requireId", () => "session-test"),
      rename: aport("session.thread.rename", () => undefined),
      setSetting: aport("session.thread.setSetting", () => undefined),
    },
  };
  // a session thread id other than the session id, when the world says so
  if (world.threadId) session.thread.requireId = port("session.thread.requireId", () => world.threadId);

  const controller = {
    queryThreadById: aport("controller.queryThreadById", () => world.thread),
    createSession: aport(
      "controller.createSession",
      () => session,
      ([a]) => [{ ...a, requestContext: Object.fromEntries(a.requestContext.entries()) }],
    ),
  };
  const storage = {
    get: aport("storage.get", () => world.storedItem ?? null),
    prepareRunStart: aport("storage.prepareRunStart", () => clone(world.prepared)),
    markPendingStart: aport("storage.markPendingStart", () => undefined),
  };
  const intake = config.hasIntake
    ? { getConfig: aport("intake.getConfig", () => world.intakeConfig) }
    : undefined;
  const boardEngine = config.hasBoardEngine
    ? { requestMove: aport("boardEngine.requestMove", () => world.transition) }
    : undefined;
  let boards;
  if (config.hasBoards) {
    const reg = world.boards;
    const sourceSymbol = Object.getOwnPropertySymbols(toBoardSource(reg))[0];
    boards = {
      [sourceSymbol]: true,
      codeRegistry: reg,
      forProject: () => reg,
      load: aport("boards.load", () => reg, undefined, (r) =>
        Object.fromEntries([...r.values()].map((b) => [b.id, { id: b.id, phases: b.phases }]))),
    };
  }
  const projects = config.hasProjects
    ? { getById: aport("projects.getById", () => world.project) }
    : undefined;
  const modelDefaults = config.hasModelDefaults
    ? { get: aport("modelDefaults.get", () => world.userDefault) }
    : undefined;
  const credentials = {
    ensureReady: aport("credentials.ensureReady", () => undefined),
    listCredentials: aport("credentials.listCredentials", () => world.credentials),
  };
  const sourceControlArg = config.sourceControl.kind === "factory"
    ? aport("sourceControl.for", () => (world.sourceControlMissing ? undefined : sourceControl), undefined, (r) => ({ integrationId: r.integrationId }))
    : sourceControl;
  return { sourceControl, sourceControlArg, controller, storage, intake, boardEngine, boards, projects, modelDefaults, credentials };
}

async function runCall(coordinator, cur, input, nowMs) {
  const journal = [];
  cur.journal = journal;
  cur.counts = new Map();
  Date.now = () => nowMs;
  const realWarn = console.warn;
  const realError = console.error;
  console.warn = (...a) => journal.push({ name: "console.warn", args: snap(a) });
  console.error = (...a) => journal.push({ name: "console.error", args: snap(a) });
  const recorded = clone(input);
  const request = clone(input);
  request.requestContext = input.requestContext ? new RequestContext(Object.entries(input.requestContext)) : input.requestContext;
  let outcome;
  try {
    outcome = { ok: snap(await coordinator.prepare(request)) };
  } catch (e) {
    const err = { name: e.name, message: e.message };
    for (const k of Object.keys(e)) err[k] = snap(e[k]);
    outcome = { err };
  } finally {
    console.warn = realWarn;
    console.error = realError;
  }
  return { nowMs, input: recorded, journal, outcome };
}

// A scenario is its world/config/input mutation plus an optional sequence of calls. Each call may
// change the world or the input before it runs and moves the clock to `at` (ms since the first
// call's clock). The credential stores, the coordinator and the fakes live across the whole
// sequence, as the module-level stores of the real code do; every scenario starts a fresh set.
async function runScenario(name, mutate, sequence = [{}]) {
  const world = baseWorld();
  const config = baseConfig();
  const input = baseInput();
  mutate({ w: world, c: config, i: input });

  const cur = { journal: [], counts: new Map() };
  resetTenantCredentialResolverForTests();
  const f = makeFakes(world, config, cur);
  if (config.credentials.registered) {
    registerTenantCredentialResolver(f.credentials, new Set(config.credentials.deploymentProviders));
  }
  const coordinator = new FactoryStartCoordinator(
    f.controller,
    f.storage,
    f.boardEngine,
    config.sourceControl.kind === "factory" ? f.sourceControlArg : f.sourceControl,
    f.intake,
    {
      projects: f.projects,
      modelDefaults: f.modelDefaults,
      contextModels: config.contextModels ?? undefined,
    },
    f.boards,
  );
  const calls = [];
  for (const step of sequence) {
    if (step.change) step.change({ w: world, c: config, i: input });
    calls.push(await runCall(coordinator, cur, input, NOW_MS + (step.at ?? 0)));
  }
  return { name, config, calls };
}

// ------------------------------------------------------------ scenarios ----

const ghIssueSource = { integrationId: "github", type: "issue", externalId: "1" };
const prSource = { integrationId: "github", type: "pull-request", externalId: "2" };
const tenRepoWorld = (w) => {
  w.links = {
    "repo-1": link("repo-1", "gh-1", { position: 0 }),
    "repo-2": link("repo-2", "gh-2", { position: 1, createdAt: T1 }),
  };
  w.repositories = { "gh-1": repo("gh-1", "111", "acme/app"), "gh-2": repo("gh-2", "222", "acme/other") };
};
const withPolicy = (c) => {
  c.hasProjects = true;
  c.hasModelDefaults = true;
};
const failOn = (w, name, message, on, errName = "Error") => {
  w.fail[name] = { on, error: { name: errName, message } };
};
const storedItem = (extra = {}) => ({
  id: "item-9",
  board: "work",
  stages: ["execute"],
  metadata: null,
  workItem: { metadata: {}, sources: [] },
  ...extra,
});
const withStored = ({ w, i }, item) => {
  w.storedItem = item;
  i.workItem.id = "item-9";
};

const SCENARIOS = [
  ["trusted_new_session", () => {}],
  ["source_control_unavailable", ({ w }) => { w.sourceControlMissing = true; }],
  ["source_control_handle_direct", ({ c }) => { c.sourceControl = { kind: "handle", integrationId: "github" }; }],
  ["source_session_not_found", ({ w }) => { w.session = null; }],
  ["source_session_other_org", ({ w }) => { w.session.orgId = "org-2"; }],
  ["source_session_other_user", ({ w }) => { w.session.userId = "user-2"; }],
  ["source_session_without_repository", ({ w }) => { delete w.session.projectRepositoryId; }],
  ["source_session_empty_repository_id", ({ w }) => { w.session.projectRepositoryId = ""; }],
  ["source_session_link_missing", ({ w }) => { w.links = {}; }],
  ["source_session_connection_missing", ({ w }) => { w.connections = {}; }],
  ["source_session_other_project", ({ w }) => { w.connections["conn-1"].factoryProjectId = "project-other"; }],
  ["source_session_lookup_throws", ({ w }) => failOn(w, "sourceControl.sessions.getBySessionId", "db down")],
  ["model_policy_factory_scope", ({ w, c }) => { withPolicy(c); w.project = { ...w.project, modelScope: "factory", defaultModelId: "project-model" }; }],
  ["model_policy_factory_scope_no_default", ({ w, c, i }) => { withPolicy(c); w.project.modelScope = "factory"; i.defaultModelId = null; }],
  ["model_policy_hybrid_runs_on_factory", ({ w, c }) => { withPolicy(c); w.project = { ...w.project, modelScope: "hybrid", defaultModelId: "hybrid-model" }; }],
  ["model_policy_user_default", ({ c }) => { withPolicy(c); }],
  ["model_policy_user_without_default", ({ w, c }) => { withPolicy(c); w.userDefault = {}; }],
  ["model_policy_user_default_absent", ({ w, c }) => { withPolicy(c); w.userDefault = undefined; }],
  ["model_policy_user_lookup_fails", ({ w, c }) => { withPolicy(c); failOn(w, "modelDefaults.get", "lookup down"); }],
  ["model_policy_project_missing", ({ w, c }) => { withPolicy(c); w.project = null; }],
  ["model_policy_project_other_org", ({ w, c }) => { withPolicy(c); w.project.orgId = "org-2"; }],
  ["model_policy_empty_project_id", ({ w, c, i }) => { withPolicy(c); i.factoryProjectId = ""; w.connections["conn-1"].factoryProjectId = ""; }],
  ["model_policy_only_projects", ({ c }) => { c.hasProjects = true; }],
  ["model_policy_only_model_defaults", ({ c }) => { c.hasModelDefaults = true; }],
  ["model_request_fields_absent", ({ i }) => { delete i.modelScope; delete i.defaultModelId; }],
  ["model_request_fields_null", ({ i }) => { i.modelScope = null; i.defaultModelId = null; }],
  ["context_model_overrides_role", ({ c, i }) => { c.contextModels = { develop: "role-model" }; i.defaultModelId = "request-model"; }],
  ["context_model_other_role", ({ c }) => { c.contextModels = { review: "role-model" }; }],
  ["model_mode_default", ({ i }) => { i.defaultModelId = null; }],
  ["model_mode_default_missing", ({ w, i }) => { i.defaultModelId = null; w.modeDefault = undefined; }],
  ["model_provider_default_from_credentials", ({ w, i }) => { i.defaultModelId = null; w.credentials = [{ provider: "anthropic", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["model_provider_default_org_scope", ({ w, c, i }) => { withPolicy(c); w.project = { ...w.project, modelScope: "factory" }; i.defaultModelId = null; w.credentials = [{ provider: "xai", scope: "org", credential: { type: "api_key", key: "k" } }, { provider: "anthropic", scope: "user", credential: { type: "api_key", key: "u" } }]; }],
  ["model_provider_default_first_listed_wins", ({ w, i }) => { i.defaultModelId = null; w.credentials = [{ provider: "xai", scope: "user", credential: { type: "api_key", key: "k" } }, { provider: "github-copilot", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["model_provider_default_mode_model_usable", ({ w, i }) => { i.defaultModelId = null; w.modeDefault = "anthropic/claude-x"; w.credentials = [{ provider: "anthropic", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["model_provider_default_openai_alias", ({ w, i }) => { i.defaultModelId = null; w.modeDefault = "openai/gpt-x"; w.credentials = [{ provider: "openai-codex", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["model_provider_default_kimi_alias", ({ w, i }) => { i.defaultModelId = null; w.modeDefault = "kimi-code-plan-cn/k"; w.credentials = [{ provider: "kimi-for-coding", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["model_provider_default_mastra_gateway", ({ w, i }) => { i.defaultModelId = null; w.modeDefault = "mastra/anthropic/x"; w.credentials = [{ provider: "mastra-gateway", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["model_gateway_credential_default", ({ w, i }) => { i.defaultModelId = null; w.modeDefault = "other/model"; w.credentials = [{ provider: "mastra-gateway", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["model_deployment_provider_usable", ({ c, w, i }) => { i.defaultModelId = null; c.credentials.deploymentProviders = ["acme"]; w.modeDefault = "acme/model"; }],
  ["model_credentials_unregistered", ({ c, i }) => { c.credentials.registered = false; i.defaultModelId = null; }],
  ["credentials_unregistered_skips_prime", ({ c }) => { c.credentials.registered = false; }],
  ["credentials_storage_unavailable", ({ w }) => failOn(w, "credentials.ensureReady", "pool closed")],
  ["credentials_storage_unavailable_no_default", ({ w, i }) => { i.defaultModelId = null; failOn(w, "credentials.ensureReady", "pool closed"); }],
  ["credentials_list_fails_at_prime", ({ w }) => failOn(w, "credentials.listCredentials", "scan failed")],
  ["credentials_list_fails_default_lookup", ({ w, i }) => { i.defaultModelId = null; failOn(w, "credentials.listCredentials", "scan failed", [1, 2]); }],
  ["model_switch_refused", ({ w }) => failOn(w, "session.model.switch", "switch refused")],
  ["subagent_model_refused", ({ w }) => failOn(w, "session.subagents.model.set", "no plan agent", [2])],
  ["all_subagent_models_refused", ({ w }) => failOn(w, "session.subagents.model.set", "nope")],
  ["org_seed_updates_unresolved_marker", ({ w }) => { w.state = { factoryOrgUnresolved: true, factoryOrgId: "org-1" }; }],
  ["org_seed_blank_org", ({ w, i }) => { i.orgId = "  "; w.session.orgId = "  "; w.project.orgId = "  "; }],
  ["org_seed_blank_org_marked_already", ({ w, i }) => { i.orgId = ""; w.session.orgId = ""; w.state = { factoryOrgUnresolved: true }; }],
  ["org_seed_padded_org", ({ w, i }) => { i.orgId = " org-1 "; w.session.orgId = " org-1 "; }],
  ["org_seed_set_fails", ({ w, i }) => { i.orgId = " org-1 "; w.session.orgId = " org-1 "; failOn(w, "session.state.set", "state locked", [2]); }],
  ["state_keeps_other_plugin_instructions", ({ w }) => { w.state = { pluginInstructions: ["keep me", "Target repository: old/repo. stale", "This card names no repository. stale"] }; }],
  ["permission_set_fails", ({ w }) => failOn(w, "session.permissions.setForTool", "denied")],
  ["thread_rename_fails", ({ w }) => failOn(w, "session.thread.rename", "no thread")],
  ["thread_id_differs_from_session", ({ w }) => { w.threadId = "thread-77"; }],
  ["request_context_user_kept", ({ i }) => { i.requestContext = { user: { workosId: "other", organizationId: "org-x" }, extra: 1 }; }],
  ["request_context_user_replaced_when_not_object", ({ i }) => { i.requestContext = { user: "nobody" }; }],
  ["request_context_user_null_replaced", ({ i }) => { i.requestContext = { user: null, keep: true }; }],
  // memory isolation
  ["trusted_existing_shared", ({ w }) => { w.thread = { resourceId: "project-123" }; }],
  ["trusted_existing_other_resource", ({ w }) => { w.thread = { resourceId: "resource-elsewhere" }; }],
  ["trusted_existing_without_resource", ({ w }) => { w.thread = {}; }],
  ["trusted_existing_isolated", ({ w }) => { w.thread = { resourceId: "session-test" }; }],
  ["untrusted_new_session", ({ i }) => { i.workItem.input.externalSource = prSource; }],
  ["untrusted_existing_isolated", ({ w, i }) => { i.workItem.input.externalSource = prSource; w.thread = { resourceId: "session-test" }; }],
  ["untrusted_existing_shared", ({ w, i }) => { i.workItem.input.externalSource = prSource; w.thread = { resourceId: "project-123" }; }],
  ["untrusted_existing_without_resource", ({ w, i }) => { i.workItem.input.externalSource = prSource; w.thread = {}; }],
  ["untrusted_base_branch_from_session", ({ w, i }) => { i.workItem.input.externalSource = prSource; w.session.baseBranch = "develop"; i.workItem.input.metadata = { baseBranch: "release" }; }],
  ["untrusted_base_branch_from_input_metadata", ({ i }) => { i.workItem.input.externalSource = prSource; i.workItem.input.metadata = { baseBranch: "release" }; }],
  ["untrusted_base_branch_non_string", ({ i }) => { i.workItem.input.externalSource = prSource; i.workItem.input.metadata = { baseBranch: 7 }; }],
  ["untrusted_base_branch_empty", ({ i }) => { i.workItem.input.externalSource = prSource; i.workItem.input.metadata = { baseBranch: "" }; }],
  ["untrusted_base_branch_empty_session", ({ w, i }) => { i.workItem.input.externalSource = prSource; w.session.baseBranch = ""; i.workItem.input.metadata = { baseBranch: "release" }; }],
  ["untrusted_no_base_branch", ({ i }) => { i.workItem.input.externalSource = prSource; }],
  ["trusted_ignores_base_branch", ({ w }) => { w.session.baseBranch = "develop"; }],
  ["github_issue_untrusted", ({ i }) => { i.workItem.input.externalSource = ghIssueSource; }],
  ["github_issue_author_trusted", ({ i }) => { i.workItem.input.externalSource = ghIssueSource; i.workItem.input.metadata = { authorTrusted: true }; }],
  ["github_issue_factory_authored", ({ i }) => { i.workItem.input.externalSource = ghIssueSource; i.workItem.input.metadata = { factoryAuthored: true }; }],
  ["github_issue_author_trusted_not_true", ({ i }) => { i.workItem.input.externalSource = ghIssueSource; i.workItem.input.metadata = { authorTrusted: "yes" }; }],
  ["gitlab_issue_untrusted", ({ i }) => { i.workItem.input.externalSource = { integrationId: "gitlab", type: "issue", externalId: "3" }; }],
  ["gitlab_pr_source_untrusted", ({ i }) => { i.workItem.input.externalSource = { integrationId: "gitlab", type: "pull-request", externalId: "3" }; }],
  ["linear_source_trusted", ({ i }) => { i.workItem.input.externalSource = { integrationId: "linear", type: "issue", externalId: "L-1" }; }],
  ["jira_source_trusted", ({ i }) => { i.workItem.input.externalSource = { integrationId: "jira", type: "issue", externalId: "J-1" }; }],
  ["github_dependabot_trusted", ({ i }) => { i.workItem.input.externalSource = { integrationId: "github", type: "dependabot-alert", externalId: "4" }; }],
  ["unknown_integration_trusted", ({ i }) => { i.workItem.input.externalSource = { integrationId: "slack", type: "message", externalId: "5" }; }],
  ["stored_item_github_issue_untrusted", (ctx) => withStored(ctx, storedItem({ externalSource: ghIssueSource })) ],
  ["stored_item_author_trusted_metadata", (ctx) => withStored(ctx, storedItem({ externalSource: ghIssueSource, metadata: { authorTrusted: true } })) ],
  ["stored_item_ignores_input_external_source", (ctx) => { withStored(ctx, storedItem()); ctx.i.workItem.input.externalSource = ghIssueSource; }],
  ["stored_item_base_branch", (ctx) => { withStored(ctx, storedItem({ workItem: { metadata: { baseBranch: "release" }, sources: [] } })); ctx.i.workItem.input.externalSource = prSource; }],
  ["stored_item_missing_falls_back_to_input", ({ i }) => { i.workItem.id = "item-9"; i.workItem.input.metadata = { repository: "acme/app" }; }],
  // review of attached pull requests
  ["review_attached_pr_without_boards", (ctx) => { withStored(ctx, storedItem({ stages: ["pr-review"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request", metadata: {} }] } })); ctx.i.workItem.role = "review"; }],
  ["review_attached_pr_in_review_phase", (ctx) => { withStored(ctx, storedItem({ stages: ["pr-review"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request", metadata: {} }] } })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  ["review_attached_pr_in_build_phase", (ctx) => { withStored(ctx, storedItem({ stages: ["execute"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request", metadata: {} }] } })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  ["review_attached_pr_destination_stage_decides", (ctx) => { withStored(ctx, storedItem({ stages: ["execute"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request", metadata: {} }] } })); ctx.i.workItem.role = "review"; ctx.i.destinationStage = "pr-review"; ctx.c.hasBoards = true; ctx.w.prepared.item.stages = ["pr-review"]; }],
  ["review_attached_pr_unknown_board", (ctx) => { withStored(ctx, storedItem({ board: "nowhere", stages: ["pr-review"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request", metadata: {} }] } })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  ["review_card_without_pr", (ctx) => { withStored(ctx, storedItem({ stages: ["pr-review"] })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  ["review_card_pr_source_card", (ctx) => { withStored(ctx, storedItem({ stages: ["pr-review"], source: "github-pr" })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  ["review_card_non_pr_source_type", (ctx) => { withStored(ctx, storedItem({ stages: ["pr-review"], workItem: { metadata: {}, sources: [{ sourceType: "issue" }] } })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  ["develop_role_attached_pr_not_untrusted", (ctx) => { withStored(ctx, storedItem({ stages: ["pr-review"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request", metadata: {} }] } })); ctx.c.hasBoards = true; }],
  ["stored_item_no_stage_review_role", (ctx) => { withStored(ctx, storedItem({ stages: [], workItem: { metadata: {}, sources: [{ sourceType: "pull-request" }] } })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  ["stored_item_default_board_name", (ctx) => { const it = storedItem({ stages: ["pr-review"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request" }] } }); delete it.board; withStored(ctx, it); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; }],
  // repository resolution
  ["repository_signal_slug", ({ w, i }) => { tenRepoWorld(w); i.workItem.input.metadata = { repository: "acme/other" }; w.session.projectRepositoryId = "repo-2"; }],
  ["repository_mismatch", ({ w, i }) => { tenRepoWorld(w); i.workItem.input.metadata = { repository: "acme/other" }; }],
  ["repository_chosen_by_run", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ metadata: { repository: "acme/other", repositoryChoice: { slug: "acme/other" } } })); }],
  ["repository_choice_for_other_slug", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ metadata: { repository: "acme/other", repositoryChoice: { slug: "acme/app" } } })); }],
  ["repository_choice_not_object", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ metadata: { repository: "acme/other", repositoryChoice: "acme/other" } })); }],
  ["repository_choice_null", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ metadata: { repository: "acme/other", repositoryChoice: null } })); }],
  ["repository_choice_but_repository_differs", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ metadata: { repository: "acme/app", repositoryChoice: { slug: "acme/other" } } })); }],
  ["repository_slug_not_linked", ({ i }) => { i.workItem.input.metadata = { repository: "acme/missing" }; }],
  ["repository_signal_non_string_ignored", ({ i }) => { i.workItem.input.metadata = { repository: 5 }; }],
  ["repository_signal_empty_ignored", ({ i }) => { i.workItem.input.metadata = { repository: "" }; }],
  ["repository_duplicate_links_environment_wins", ({ w, i }) => { w.links = { "repo-1": link("repo-1", "gh-1", { inEnvironment: false }), "repo-3": link("repo-3", "gh-1", { createdAt: T1 }) }; i.workItem.input.metadata = { repository: "acme/app" }; w.session.projectRepositoryId = "repo-3"; }],
  ["repository_duplicate_links_ambiguous_first_match", ({ w, i }) => { w.links = { "repo-1": link("repo-1", "gh-1"), "repo-3": link("repo-3", "gh-1", { createdAt: T1 }) }; i.workItem.input.metadata = { repository: "acme/app" }; }],
  ["repository_duplicate_links_none_in_environment", ({ w, i }) => { w.links = { "repo-1": link("repo-1", "gh-1", { inEnvironment: false }), "repo-3": link("repo-3", "gh-1", { inEnvironment: false }) }; i.workItem.input.metadata = { repository: "acme/app" }; }],
  ["github_repository_id_match", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ workItem: { metadata: { githubRepositoryId: 222 }, sources: [] } })); ctx.w.session.projectRepositoryId = "repo-2"; }],
  ["github_repository_id_string_match", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ workItem: { metadata: { githubRepositoryId: "222" }, sources: [] } })); ctx.w.session.projectRepositoryId = "repo-2"; }],
  ["github_repository_id_beats_slug_signal", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ metadata: { repository: "acme/app" }, workItem: { metadata: { githubRepositoryId: 222 }, sources: [] } })); ctx.w.session.projectRepositoryId = "repo-2"; }],
  ["github_repository_id_unlinked_falls_to_slug", (ctx) => { withStored(ctx, storedItem({ metadata: { repository: "acme/app" }, workItem: { metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["github_repository_id_unlinked_url_hint", (ctx) => { withStored(ctx, storedItem({ workItem: { url: "https://github.com/acme/gone/issues/12", metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["github_repository_id_unlinked_pull_url_hint", (ctx) => { withStored(ctx, storedItem({ workItem: { url: "http://git.example.com/group/sub/gone/-/merge_requests/7?x=1", metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["github_repository_id_unlinked_pull_path", (ctx) => { withStored(ctx, storedItem({ workItem: { url: "https://github.com/acme/gone/pull/9#c", metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["github_repository_id_unlinked_unparsable_url", (ctx) => { withStored(ctx, storedItem({ workItem: { url: "https://github.com/acme/gone", metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["github_repository_id_unlinked_url_digits_then_junk", (ctx) => { withStored(ctx, storedItem({ workItem: { url: "https://github.com/acme/gone/issues/12abc", metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["github_repository_id_unlinked_url_non_http", (ctx) => { withStored(ctx, storedItem({ workItem: { url: "ftp://github.com/acme/gone/issues/12", metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["github_repository_id_unlinked_no_url", (ctx) => { withStored(ctx, storedItem({ workItem: { metadata: { githubRepositoryId: 999 }, sources: [] } })); }],
  ["gitlab_id_on_github_source_control", (ctx) => { withStored(ctx, storedItem({ workItem: { metadata: { gitlabProjectId: 5 }, sources: [] } })); }],
  ["gitlab_id_with_gitlab_integration", (ctx) => { ctx.c.sourceControl.integrationId = "gitlab"; ctx.w.connections["conn-1"].integrationId = "gitlab"; withStored(ctx, storedItem({ workItem: { metadata: { gitlabProjectId: "111" }, sources: [] } })); }],
  ["github_id_on_gitlab_source_control", (ctx) => { ctx.c.sourceControl.integrationId = "gitlab"; ctx.w.connections["conn-1"].integrationId = "gitlab"; withStored(ctx, storedItem({ workItem: { metadata: { githubRepositoryId: 5 }, sources: [] } })); }],
  ["other_integration_ignores_provider_ids", (ctx) => { ctx.c.sourceControl.integrationId = "bitbucket"; ctx.w.connections["conn-1"].integrationId = "bitbucket"; withStored(ctx, storedItem({ workItem: { metadata: { githubRepositoryId: 5, gitlabProjectId: 6 }, sources: [] } })); }],
  ["mapped_linear_repository", (ctx) => { tenRepoWorld(ctx.w); ctx.w.intakeConfig = { linear: { repositoryByLinearProject: { "lp-1": "acme/other" } } }; withStored(ctx, storedItem({ workItem: { metadata: { linearProjectId: "lp-1" }, sources: [] } })); ctx.w.session.projectRepositoryId = "repo-2"; }],
  ["mapped_linear_repository_unlinked", (ctx) => { ctx.w.intakeConfig = { linear: { repositoryByLinearProject: { "lp-1": "acme/gone" } } }; withStored(ctx, storedItem({ workItem: { metadata: { linearProjectId: "lp-1" }, sources: [] } })); }],
  ["linear_project_without_mapping", (ctx) => { ctx.w.intakeConfig = { linear: { repositoryByLinearProject: {} } }; withStored(ctx, storedItem({ workItem: { metadata: { linearProjectId: "lp-1" }, sources: [] } })); }],
  ["linear_project_non_string", (ctx) => { ctx.w.intakeConfig = { linear: { repositoryByLinearProject: { 5: "acme/gone" } } }; withStored(ctx, storedItem({ workItem: { metadata: { linearProjectId: 5 }, sources: [] } })); }],
  ["linear_mapping_loses_to_slug_signal", (ctx) => { tenRepoWorld(ctx.w); ctx.w.intakeConfig = { linear: { repositoryByLinearProject: { "lp-1": "acme/other" } } }; withStored(ctx, storedItem({ metadata: { repository: "acme/app" }, workItem: { metadata: { linearProjectId: "lp-1" }, sources: [] } })); }],
  ["intake_config_without_linear", (ctx) => { ctx.w.intakeConfig = {}; withStored(ctx, storedItem()); }],
  ["no_intake", ({ c }) => { c.hasIntake = false; }],
  ["intake_config_fails", ({ w }) => failOn(w, "intake.getConfig", "intake down")],
  ["no_linked_repositories", ({ w }) => { w.links = {}; }],
  ["linked_repository_row_missing", ({ w }) => { w.repositories = {}; }],
  ["only_repository_resolves", () => {}],
  ["connection_of_other_integration_ignored", ({ w }) => { w.connections["conn-1"].integrationId = "gitlab"; }],
  ["connection_list_walk_skips_missing_connection", ({ w }) => { w.connections["conn-2"] = { id: "conn-2", integrationId: "github", factoryProjectId: "project-123" }; failOn(w, "sourceControl.projectRepositories.list", "gone", [1], "SourceControlConnectionNotFoundError"); }],
  ["connection_list_walk_other_error_propagates", ({ w }) => failOn(w, "sourceControl.projectRepositories.list", "list broke", [1])],
  ["connection_list_fails", ({ w }) => failOn(w, "sourceControl.connections.list", "connections down")],
  ["repository_get_fails_after_all_issued", ({ w }) => { tenRepoWorld(w); failOn(w, "sourceControl.repositories.get", "get broke", [1]); }],
  ["ambiguous_bound_repository", ({ w }) => { tenRepoWorld(w); }],
  ["ambiguous_bound_second_repository", ({ w }) => { tenRepoWorld(w); w.session.projectRepositoryId = "repo-2"; }],
  ["ambiguous_environment_skips_other_integration", ({ w }) => { tenRepoWorld(w); w.connections["conn-2"] = { id: "conn-2", integrationId: "gitlab", factoryProjectId: "project-123" }; w.links["repo-3"] = link("repo-3", "gh-3", { connectionId: "conn-2", position: 2 }); w.repositories["gh-3"] = repo("gh-3", "333", "acme/third"); }],
  ["ambiguous_environment_skips_missing_repository", ({ w }) => { tenRepoWorld(w); w.links["repo-3"] = link("repo-3", "gh-missing", { position: 2 }); }],
  ["ambiguous_environment_sorted_by_position_then_created", ({ w }) => { w.links = { "repo-1": link("repo-1", "gh-1", { position: 1 }), "repo-2": link("repo-2", "gh-2", { position: 0, createdAt: T1 }), "repo-3": link("repo-3", "gh-3", { position: 0, createdAt: T0 }) }; w.repositories = { "gh-1": repo("gh-1", "111", "acme/app"), "gh-2": repo("gh-2", "222", "acme/b"), "gh-3": repo("gh-3", "333", "acme/c") }; }],
  ["ambiguous_environment_ignores_links_out_of_environment", ({ w }) => { tenRepoWorld(w); w.links["repo-3"] = link("repo-3", "gh-3", { inEnvironment: false, position: 2 }); w.repositories["gh-3"] = repo("gh-3", "333", "acme/third"); }],
  ["ambiguous_bound_not_a_candidate", ({ w }) => { tenRepoWorld(w); w.links["repo-9"] = link("repo-9", "gh-9", { connectionId: "conn-9" }); w.connections["conn-9"] = { id: "conn-9", integrationId: "github", factoryProjectId: "project-123" }; w.connectionList = [w.connections["conn-1"]]; w.repositories["gh-9"] = repo("gh-9", "999", "acme/ninth"); w.session.projectRepositoryId = "repo-9"; }],
  ["ambiguous_bound_link_not_in_connection_list", ({ w }) => { tenRepoWorld(w); w.links["repo-9"] = link("repo-9", "gh-2", { connectionId: "conn-1" }); w.hiddenLinks = ["repo-9"]; w.session.projectRepositoryId = "repo-9"; }],
  ["ambiguous_bound_repository_row_missing", ({ w }) => { tenRepoWorld(w); w.links["repo-9"] = link("repo-9", "gh-gone", { connectionId: "conn-1" }); w.session.projectRepositoryId = "repo-9"; }],
  ["ambiguous_bound_link_row_missing", ({ w }) => { tenRepoWorld(w); w.session.projectRepositoryId = "repo-gone"; }],
  ["ambiguous_environment_listing_fails", ({ w }) => { tenRepoWorld(w); failOn(w, "sourceControl.projectRepositories.listByProject", "by project down"); }],
  ["mismatched_repository_own_slug_lookup_fails", ({ w, i }) => { tenRepoWorld(w); i.workItem.input.metadata = { repository: "acme/other" }; w.session.projectRepositoryId = "repo-2"; failOn(w, "sourceControl.projectRepositories.get", "no", [2]); }],
  ["mismatch_chosen_by_run_instruction_filed_elsewhere", (ctx) => { tenRepoWorld(ctx.w); withStored(ctx, storedItem({ metadata: { repository: "acme/other", repositoryChoice: { slug: "acme/other" } } })); }],
  ["chosen_by_run_own_slug_link_without_repository", (ctx) => { tenRepoWorld(ctx.w); ctx.w.session.projectRepositoryId = "repo-9"; ctx.w.links["repo-9"] = link("repo-9", "gh-gone"); withStored(ctx, storedItem({ metadata: { repository: "acme/other", repositoryChoice: { slug: "acme/other" } } })); }],
  ["chosen_by_run_own_slug_link_missing_repository_id", (ctx) => { tenRepoWorld(ctx.w); ctx.w.session.projectRepositoryId = "repo-9"; ctx.w.links["repo-9"] = link("repo-9", "gh-1"); withStored(ctx, storedItem({ metadata: { repository: "acme/other", repositoryChoice: { slug: "acme/other" } } })); }],
  // storage and board transition
  ["prepared_replayed", ({ w }) => { w.prepared.replayed = true; }],
  ["prepared_without_replayed_flag", ({ w }) => { delete w.prepared.replayed; }],
  ["prepared_expected_binding", (ctx) => { ctx.i.workItem.id = "item-9"; ctx.i.expectedBindingId = "binding-0"; ctx.w.storedItem = storedItem(); }],
  ["prepare_run_start_fails", ({ w }) => failOn(w, "storage.prepareRunStart", "constraint")],
  ["destination_moved", ({ i }) => { i.destinationStage = "review"; }],
  ["destination_already_there", ({ i, w }) => { i.destinationStage = "build"; w.prepared.item.stages = ["build"]; }],
  ["destination_item_in_two_stages", ({ i, w }) => { i.destinationStage = "build"; w.prepared.item.stages = ["build", "review"]; }],
  ["destination_item_in_no_stage", ({ i, w }) => { i.destinationStage = "build"; w.prepared.item.stages = []; }],
  ["destination_other_board", ({ i, w }) => { i.destinationStage = "review"; w.prepared.item.board = "review"; }],
  ["destination_rejected", ({ i, w }) => { i.destinationStage = "review"; w.transition = { status: "rejected", reason: "stage locked" }; }],
  ["destination_rejected_with_details", ({ i, w }) => { i.destinationStage = "review"; w.transition = { status: "rejected", reason: "stage locked", code: "locked", details: { stage: "review" } }; }],
  ["destination_accepted_without_revision", ({ i, w }) => { i.destinationStage = "review"; w.transition = { status: "accepted" }; }],
  ["destination_unrecognized_status_still_sent", ({ i, w }) => { i.destinationStage = "review"; w.transition = { status: "deferred", revision: 5 }; }],
  ["destination_engine_unavailable", ({ i, c }) => { i.destinationStage = "review"; c.hasBoardEngine = false; }],
  ["destination_already_there_engine_unavailable", ({ i, c }) => { i.destinationStage = "build"; c.hasBoardEngine = false; }],
  ["destination_move_throws", ({ i, w }) => { i.destinationStage = "review"; failOn(w, "boardEngine.requestMove", "engine down"); }],
  ["destination_empty_string_means_none", ({ i }) => { i.destinationStage = ""; }],
  ["destination_actor_started_by", ({ i }) => { i.destinationStage = "review"; i.startedBy = { type: "agent", id: "bot-1" }; }],
  ["destination_actor_factory_principal", ({ i, w }) => { i.destinationStage = "review"; i.userId = "factory-project:p1"; w.session.userId = "factory-project:p1"; }],
  ["destination_actor_started_by_beats_principal", ({ i, w }) => { i.destinationStage = "review"; i.userId = "factory-project:p1"; w.session.userId = "factory-project:p1"; i.startedBy = { type: "human", id: "alice" }; }],
  ["destination_uses_stored_stage_for_untrusted_check", (ctx) => { withStored(ctx, storedItem()); ctx.i.destinationStage = "review"; }],
  ["mark_pending_failed_throws_after_reject", ({ i, w }) => { i.destinationStage = "review"; w.transition = { status: "rejected", reason: "no" }; failOn(w, "storage.markPendingStart", "mark failed"); }],
  ["mark_pending_sent_throws", ({ w }) => failOn(w, "storage.markPendingStart", "mark failed")],
  ["thread_set_work_item_setting_fails", ({ w }) => failOn(w, "session.thread.setSetting", "no setting", [2])],
  ["create_session_fails", ({ w }) => failOn(w, "controller.createSession", "pool")],
  ["thread_lookup_fails", ({ w }) => failOn(w, "controller.queryThreadById", "thread down")],
  ["storage_get_fails", (ctx) => { ctx.i.workItem.id = "item-9"; failOn(ctx.w, "storage.get", "storage down"); }],
  ["storage_get_empty_id_skips_lookup", ({ i }) => { i.workItem.id = ""; }],
  ["session_row_id_differs_from_request", ({ w }) => { w.session = { ...w.session, sessionId: "session-row" }; }],
  ["single_slug_linked_twice_both_in_environment", ({ w }) => { w.links = { "repo-1": link("repo-1", "gh-1"), "repo-3": link("repo-3", "gh-1", { createdAt: T1 }) }; }],
  ["single_slug_linked_twice_one_in_environment", ({ w }) => { w.links = { "repo-1": link("repo-1", "gh-1", { inEnvironment: false }), "repo-3": link("repo-3", "gh-1", { createdAt: T1 }) }; w.session.projectRepositoryId = "repo-3"; }],
  ["model_deployment_provider_beats_connected_default", ({ c, w, i }) => { i.defaultModelId = null; c.credentials.deploymentProviders = ["acme"]; w.modeDefault = "acme/model"; w.credentials = [{ provider: "anthropic", scope: "user", credential: { type: "api_key", key: "k" } }]; }],
  ["boards_load_fails", (ctx) => { withStored(ctx, storedItem({ stages: ["pr-review"], workItem: { metadata: {}, sources: [{ sourceType: "pull-request" }] } })); ctx.i.workItem.role = "review"; ctx.c.hasBoards = true; failOn(ctx.w, "boards.load", "boards down"); }],
];

const KEY = "credentials.ensureReady";
const CRED = (provider, scope = "user") => ({ provider, scope, credential: { type: "api_key", key: "k" } });
const noDefault = ({ i }) => { i.defaultModelId = null; };
const tenant = (org, user) => ({ w, i }) => { i.orgId = org; i.userId = user; w.session.orgId = org; w.session.userId = user; w.project = { ...w.project, orgId: org }; };
const MULTI = [
  ["multi_second_prepare_within_ttl", () => {}, [{}, { at: 5_000 }]],
  ["multi_third_prepare_within_ttl_of_first", () => {}, [{}, { at: 5_000 }, { at: 14_999 }]],
  ["multi_ttl_boundary_refetches", () => {}, [{}, { at: 15_000 }]],
  ["multi_ttl_just_inside_reuses", () => {}, [{}, { at: 14_999 }]],
  ["multi_refetch_restarts_ttl", () => {}, [{}, { at: 15_000 }, { at: 29_999 }, { at: 30_000 }]],
  ["multi_failed_init_within_backoff_skips_ensure_ready", ({ w }) => failOn(w, KEY, "db down", [1]), [{}, { at: 5_000 }]],
  ["multi_failed_init_backoff_boundary_retries", ({ w }) => failOn(w, KEY, "db down", [1]), [{}, { at: 15_000 }]],
  ["multi_failed_init_just_inside_skips", ({ w }) => failOn(w, KEY, "db down", [1]), [{}, { at: 14_999 }]],
  ["multi_failed_init_every_attempt", ({ w }) => failOn(w, KEY, "db down"), [{}, { at: 15_000 }, { at: 20_000 }, { at: 30_000 }]],
  ["multi_failed_init_then_recovers_then_ttl", ({ w }) => failOn(w, KEY, "db down", [1]), [{}, { at: 15_000 }, { at: 20_000 }, { at: 30_000 }]],
  ["multi_failed_init_blocks_other_tenant", ({ w }) => failOn(w, KEY, "db down", [1]), [{}, { at: 1_000, change: tenant("org-2", "user-2") }]],
  ["multi_failed_init_other_tenant_after_backoff", ({ w }) => failOn(w, KEY, "db down", [1]), [{}, { at: 16_000, change: tenant("org-2", "user-2") }]],
  ["multi_list_credentials_fails_then_retried", ({ w }) => failOn(w, "credentials.listCredentials", "scan failed", [1]), [{}, { at: 1_000 }]],
  ["multi_different_org_own_snapshot", () => {}, [{}, { at: 1_000, change: tenant("org-2", "user-1") }]],
  ["multi_different_user_own_snapshot", () => {}, [{}, { at: 1_000, change: tenant("org-1", "user-2") }]],
  ["multi_different_scope_own_snapshot", () => {}, [{}, { at: 1_000, change: ({ i }) => { i.modelScope = "factory"; } }]],
  ["multi_same_tenant_returns_after_other", () => {}, [{}, { at: 1_000, change: tenant("org-2", "user-2") }, { at: 2_000, change: tenant("org-1", "user-1") }]],
  ["multi_stale_snapshot_keeps_old_provider_default", noDefault, [{ change: ({ w }) => { w.credentials = [CRED("anthropic")]; } }, { at: 5_000, change: ({ w }) => { w.credentials = [CRED("xai")]; } }]],
  ["multi_expired_snapshot_picks_up_new_provider", noDefault, [{ change: ({ w }) => { w.credentials = [CRED("anthropic")]; } }, { at: 15_000, change: ({ w }) => { w.credentials = [CRED("xai")]; } }]],
  ["multi_failed_init_keeps_previous_snapshot", noDefault, [{ change: ({ w }) => { w.credentials = [CRED("anthropic")]; } }, { at: 20_000, change: ({ w }) => { failOn(w, KEY, "db down", [1]); w.credentials = [CRED("xai")]; } }, { at: 21_000 }]],
  ["multi_unregistered_resolver_never_touches_credentials", ({ c }) => { c.credentials.registered = false; }, [{}, { at: 20_000 }]],
];

const results = [];
for (const [name, mutate] of SCENARIOS) results.push(await runScenario(name, mutate));
for (const [name, mutate, sequence] of MULTI) results.push(await runScenario(name, mutate, sequence));

const out = process.argv[2] ?? new URL("./fixtures/start_coordinator_capture.json", import.meta.url).pathname;
writeFileSync(
  out,
  `${JSON.stringify(
    {
      capturedFrom: {
        file: "dist/rules/start-coordinator.js",
        package: "@mastra/factory",
        version,
        runtime: `node ${process.version}`,
        driver: "tests/capture_start_coordinator.mjs",
      },
      scenarios: results,
    },
    null,
    1,
  )}\n`,
);
console.log(`${results.length} scenarios -> ${out}`);
