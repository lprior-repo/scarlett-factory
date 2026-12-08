// Captures the REAL @mastra/factory Linear integration (dist
// integrations/linear/integration.js) and writes two fixtures:
//
//   tests/fixtures/linear-oauth.json       — OAuth scenarios, the legacy recording
//                                            format {name, input, requests, result}.
//   tests/fixtures/linear-integration.json — single-flight refresh + intake
//                                            integration, the journal format
//                                            {name, setup, steps, journal, results,
//                                            finalStore}.
//
// Every port call (storage.connections.*, fetch to the token and GraphQL endpoints)
// is journaled in call order WITH its arguments and its return or throw. Each fake
// answers one macrotask later and may park on a named gate a `release` step opens, so
// two racing callers interleave exactly as they do in Node. Only the real JS decides
// what is called; the fakes answer from a scenario's scripted responses and stored row.
//
//   MASTRA_LAB=<dir containing node_modules/@mastra/factory> node capture_linear.mjs
import { readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { createRequire } from "node:module";

const MASTRA_LAB =
  process.env.MASTRA_LAB ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules";
const PKG = join(MASTRA_LAB, "@mastra", "factory");
const DIST = join(PKG, "dist");
const req = createRequire(join(PKG, "package.json"));
const { LinearIntegration, LinearReauthRequiredError } = await import(
  join(DIST, "integrations", "linear", "integration.js")
);
const version = JSON.parse(readFileSync(join(PKG, "package.json"), "utf8")).version;

const HERE = dirname(fileURLToPath(import.meta.url));
const FIXTURES = join(HERE, "fixtures");
const CLIENT_ID = "cid";
const CLIENT_SECRET = "csec";
const ORG = "org1";
const T0 = "2024-01-01T00:00:00.000Z";
const NOW = 1_800_000_000_000;
const FLUSH_ROUNDS = 40;
const SETTLE_ROUNDS = 400;
const MICROTASK_ROUNDS = 200;

// ---------------------------------------------------------------- helpers ----
const clone = (x) => (x === undefined ? undefined : JSON.parse(JSON.stringify(x)));
const tick = () => new Promise((resolve) => setImmediate(resolve));
const drainMicrotasks = async () => {
  for (let round = 0; round < MICROTASK_ROUNDS; round++) await Promise.resolve();
};
function deferred() {
  let resolve;
  const promise = new Promise((r) => (resolve = r));
  return { promise, resolve };
}
const isReauth = (e) => e instanceof LinearReauthRequiredError;
const errorView = (e) => ({
  name: e.name ?? "Error",
  message: e.message,
  code: e.code ?? null,
  status: e.status ?? null,
  retryAfterSeconds: e.retryAfterSeconds ?? null,
  path: e.path ?? null,
  isReauth: isReauth(e),
});
function makeHttpResponse(response) {
  const status = response.status;
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => response.body,
    headers: {
      get: (name) =>
        name.toLowerCase() === "retry-after" && response.retryAfter != null
          ? String(response.retryAfter)
          : null,
    },
  };
}
const PROJECTS = { ensureReady: async () => {}, getById: async () => null };
const AUTH = { enabled: () => false };
function buildIntegration(storage, fetchImpl, nowMs) {
  globalThis.fetch = fetchImpl;
  Date.now = () => nowMs;
  const integration = new LinearIntegration({ clientId: CLIENT_ID, clientSecret: CLIENT_SECRET });
  integration.initialize({ storage, projects: PROJECTS, auth: AUTH });
  return integration;
}

// ------------------------------------------------------------- oauth ------ ----
// The token-endpoint fetch fake: journals each request with its form and records the
// scripted response, answering one macrotask later.
function makeTokenFetch(tokens, requests) {
  let index = 0;
  return async (url, init) => {
    const response = tokens[Math.min(index, tokens.length - 1)];
    const record = index;
    index += 1;
    requests[record] = {
      url,
      method: init.method,
      headers: init.headers,
      form: Object.fromEntries(init.body),
      responseStatus: response.status,
      responseBody: response.body,
    };
    await tick();
    return makeHttpResponse(response);
  };
}
// The storage fake for the OAuth scenarios: one row for the org, journaled writes.
function makeOAuthStorage(store) {
  let row = store
    ? { id: "conn-org1", orgId: ORG, userId: "user-1", data: clone(store), createdAt: T0, updatedAt: T0 }
    : null;
  const writes = [];
  return {
    writes,
    getState: () => (row ? clone(row.data) : null),
    connections: {
      get: async (orgId) => {
        await tick();
        return row ? clone(row) : null;
      },
      update: async (orgId, merge) => {
        await tick();
        if (row) row.data = merge(row.data);
        writes.push(["update", orgId]);
      },
      upsert: async (orgId, input) => {
        await tick();
        row = { id: "conn-" + orgId, orgId, userId: input.userId, data: input.data, createdAt: T0, updatedAt: T0 };
      },
    },
  };
}
const jsConnection = (c) => ({
  orgId: c.orgId,
  accessToken: c.accessToken,
  refreshToken: c.refreshToken ?? null,
  expiresAt: c.expiresAtMs == null ? null : new Date(c.expiresAtMs),
  scope: c.scope ?? null,
});

async function runOAuthScenario(scenario) {
  const input = scenario.input;
  const nowMs = input.nowMs ?? NOW;
  const storage = makeOAuthStorage(input.store ?? null);
  const requests = [];
  const integration = buildIntegration(storage, makeTokenFetch(scenario.tokens ?? [], requests), nowMs);
  let result;
  try {
    if (scenario.kind === "authorize") {
      result = { ok: true, value: integration.buildAuthorizeUrl(input.state, input.redirectUri) };
    } else if (scenario.kind === "exchange") {
      const tokens = await integration.exchangeOAuthCode(input.code, input.redirectUri);
      const expiresInMs = tokens.expiresAt ? tokens.expiresAt.getTime() - nowMs : null;
      result = {
        ok: true,
        value: {
          token: tokens.accessToken,
          tokens: {
            accessToken: tokens.accessToken,
            refreshToken: tokens.refreshToken,
            expiresInMs,
            scope: tokens.scope,
          },
          stored: storage.getState(),
          writes: storage.writes,
        },
      };
    } else if (scenario.kind === "fresh") {
      const token = await integration.getFreshAccessToken(jsConnection(input.connection));
      result = { ok: true, value: { token, stored: storage.getState(), writes: storage.writes } };
    } else {
      result = { ok: true, value: integration.canPostComments({ scope: input.scope ?? null }) };
    }
  } catch (error) {
    result = { ok: false, error: errorView(error) };
  }
  return { name: scenario.name, input, requests, result };
}

// --------------------------------------------------------- integration ----
// The storage fake for the integration scenarios: one row per org, journaled, each
// answering a macrotask later. `getState(orgId)` reads the live row for the fixture.
function makeIntegrationStorage(rows, journal) {
  const store = new Map();
  for (const [orgId, data] of Object.entries(rows ?? {})) {
    store.set(
      orgId,
      data
        ? { id: "conn-" + orgId, orgId, userId: "user-1", data: clone(data), createdAt: T0, updatedAt: T0 }
        : null,
    );
  }
  return {
    getState: (orgId) => {
      const row = store.get(orgId);
      return row ? clone(row.data) : null;
    },
    connections: {
      get: async (orgId) => {
        journal.push({ name: "storage.connections.get", args: [orgId] });
        await tick();
        const row = store.get(orgId);
        return row ? clone(row) : null;
      },
      update: async (orgId, merge) => {
        journal.push({ name: "storage.connections.update", args: [orgId] });
        await tick();
        const row = store.get(orgId);
        if (row) row.data = merge(row.data);
      },
      upsert: async (orgId, input) => {
        journal.push({ name: "storage.connections.upsert", args: [orgId] });
        await tick();
        store.set(orgId, {
          id: "conn-" + orgId,
          orgId,
          userId: input.userId,
          data: input.data,
          createdAt: T0,
          updatedAt: T0,
        });
      },
    },
  };
}
// The fetch fake for the integration scenarios: journals the token or GraphQL call,
// answers a macrotask later, parks on a named gate, and records the response it gave.
function makeIntegrationFetch(script, journal, gate) {
  const counts = {};
  return async (url, init) => {
    const isToken = url.includes("/oauth/token");
    const name = isToken ? "fetch.token" : "fetch.graphql";
    const args = isToken
      ? { url, form: Object.fromEntries(init.body) }
      : { url, authorization: init.headers.authorization, query: JSON.parse(init.body).query, variables: JSON.parse(init.body).variables };
    const entry = { name, args };
    journal.push(entry);
    const responses = script[name] ?? [];
    const index = (counts[name] = (counts[name] ?? -1) + 1);
    const response = responses[Math.min(index, responses.length - 1)];
    await tick();
    if (response.gate !== undefined) {
      entry.gate = response.gate;
      await gate(response.gate).promise;
    }
    entry.ret = { status: response.status, body: response.body, retryAfter: response.retryAfter ?? null };
    return makeHttpResponse(response);
  };
}

const INTEGRATION_CALLS = {
  getFreshAccessToken: (call, integration) =>
    integration.getFreshAccessToken({ ...jsConnection(call.connection), orgId: call.orgId }),
  "intake.listSources": (call, integration) => integration.intake.listSources({ orgId: call.orgId }),
  "intake.listItems": (call, integration) =>
    integration.intake.listItems({
      orgId: call.orgId,
      sourceIds: call.sourceIds,
      attributionSourceIds: call.attributionSourceIds ?? null,
      cursor: call.cursor ?? null,
    }),
  resolveIntakeDispatch: (call, integration) =>
    integration.intake.resolveIntakeDispatch({ orgId: call.orgId, externalSource: call.externalSource }),
};

async function runIntegrationScenario(spec) {
  const nowMs = spec.setup.nowMs;
  const journal = [];
  const gates = new Map();
  const gate = (name) => {
    if (!gates.has(name)) gates.set(name, deferred());
    return gates.get(name);
  };
  const storage = makeIntegrationStorage(spec.setup.rows, journal);
  const integration = buildIntegration(storage, makeIntegrationFetch(spec.fetch ?? {}, journal, gate), nowMs);
  const tasks = new Map();
  const results = [];
  for (const step of spec.steps) {
    await drainMicrotasks();
    if (step.op === "start") {
      const task = { done: false };
      const run = INTEGRATION_CALLS[step.call.fn];
      task.promise = run(step.call, integration).then(
        (value) => Object.assign(task, { done: true, value: clone(value ?? null) }),
        (error) => Object.assign(task, { done: true, error: errorView(error) }),
      );
      tasks.set(step.id, task);
    } else if (step.op === "flush") {
      for (let round = 0; round < FLUSH_ROUNDS; round++) await tick();
    } else if (step.op === "settle") {
      const task = tasks.get(step.id);
      for (let round = 0; round < SETTLE_ROUNDS && !task.done; round++) await tick();
      if (!task.done) throw new Error(`${spec.name}: task ${step.id} never settled`);
      results.push(
        task.error === undefined ? { id: step.id, ok: task.value } : { id: step.id, err: task.error },
      );
    } else if (step.op === "release") {
      gate(step.gate).resolve();
    } else {
      throw new Error(`${spec.name}: unknown step ${step.op}`);
    }
  }
  await drainMicrotasks();
  for (const [id, task] of tasks) if (!task.done) throw new Error(`${spec.name}: task ${id} left running`);
  const finalStore = {};
  for (const orgId of Object.keys(spec.setup.rows ?? {})) finalStore[orgId] = storage.getState(orgId);
  return { name: spec.name, setup: spec.setup, steps: spec.steps, journal, results, finalStore };
}

// ------------------------------------------------------------- scenarios ----
const oauth = (name, kind, input, tokens) => ({ name, kind, input, tokens });
const row = (accessToken, refreshToken, expiresAtMs, scope = "read,comments:create") => ({
  accessToken,
  refreshToken,
  expiresAtMs,
  scope,
  workspaceName: null,
  workspaceUrlKey: null,
});
const conn = (orgId, accessToken, refreshToken, expiresAtMs, scope = "read,comments:create") => ({
  orgId,
  accessToken,
  refreshToken,
  expiresAtMs,
  scope,
});
const ok = (body) => ({ status: 200, body });
const EXPIRED = 1_799_999_999_000;
const FRESH = 1_800_003_600_000;
const SKEW = 1_800_000_030_000;
const REFRESH_OK = ok({ access_token: "tok-new", refresh_token: "rt-2", expires_in: 3600, scope: "read,comments:create" });
const REDIRECT = "https://factory.example/auth/linear/callback";

const OAUTH_SCENARIOS = [
  oauth("authorize_url", "authorize", { clientId: CLIENT_ID, redirectUri: REDIRECT + "?x=1", state: "st.ate" }),
  oauth("exchange_code_success", "exchange", { code: "code-1", redirectUri: REDIRECT, nowMs: NOW, store: null }, [ok({ access_token: "tok-new", refresh_token: "rt-x", expires_in: 3600, scope: null })]),
  oauth("exchange_code_rejected_400", "exchange", { code: "bad", redirectUri: REDIRECT, nowMs: NOW, store: null }, [{ status: 400, body: { error: "invalid_grant" } }]),
  oauth("exchange_code_no_access_token", "exchange", { code: "code-2", redirectUri: REDIRECT, nowMs: NOW, store: null }, [ok({ refresh_token: "rt-x" })]),
  oauth("fresh_token_no_refresh", "fresh", { connection: conn(ORG, "tok-a", "rt-1", FRESH), nowMs: NOW, store: row("tok-a", "rt-1", FRESH) }),
  oauth("fresh_token_no_expiry", "fresh", { connection: conn(ORG, "tok-a", "rt-1", null), nowMs: NOW, store: row("tok-a", "rt-1", null) }),
  oauth("expiring_within_skew_refreshes", "fresh", { connection: conn(ORG, "tok-a", "rt-1", SKEW), nowMs: NOW, store: row("tok-a", "rt-1", SKEW) }, [REFRESH_OK]),
  oauth("expired_token_refreshes", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: row("tok-a", "rt-1", EXPIRED) }, [REFRESH_OK]),
  oauth("refresh_without_rotation_clears_refresh_token", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: row("tok-a", "rt-1", EXPIRED) }, [ok({ access_token: "tok-new", expires_in: 60 })]),
  oauth("expired_no_refresh_token_reauth", "fresh", { connection: conn(ORG, "tok-a", null, EXPIRED), nowMs: NOW, store: row("tok-a", null, EXPIRED) }),
  oauth("expired_connection_removed_reauth", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: null }),
  oauth("expired_stored_already_refreshed_by_other", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: row("tok-other", "rt-9", FRESH) }),
  oauth("refresh_rejected_400", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: row("tok-a", "rt-1", EXPIRED) }, [{ status: 400, body: { error: "invalid_grant" } }]),
  oauth("refresh_rejected_401", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: row("tok-a", "rt-1", EXPIRED) }, [{ status: 401, body: { error: "invalid_grant" } }]),
  oauth("refresh_rejected_500", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: row("tok-a", "rt-1", EXPIRED) }, [{ status: 500, body: { error: "invalid_grant" } }]),
  oauth("refresh_no_access_token", "fresh", { connection: conn(ORG, "tok-a", "rt-1", EXPIRED), nowMs: NOW, store: row("tok-a", "rt-1", EXPIRED) }, [ok({ expires_in: 10 })]),
  oauth("can_post_comments null", "scope", { scope: null }),
  oauth("can_post_comments \"\"", "scope", { scope: "" }),
  oauth("can_post_comments \"read\"", "scope", { scope: "read" }),
  oauth("can_post_comments \"read,comments:create\"", "scope", { scope: "read,comments:create" }),
  oauth("can_post_comments \"read write\"", "scope", { scope: "read write" }),
  oauth("can_post_comments \"admin\"", "scope", { scope: "admin" }),
  oauth("can_post_comments \"read  ,  comments:create\"", "scope", { scope: "read  ,  comments:create" }),
  oauth("can_post_comments \"comments:create-ish\"", "scope", { scope: "comments:create-ish" }),
  oauth("can_post_comments \"read\\tadmin\"", "scope", { scope: "read\tadmin" }),
  // Tab is a scope separator exactly as whitespace and commas are, and the empty
  // token a leading separator leaves is dropped before the grant is checked.
  oauth("can_post_comments \"comments:create\\tread\"", "scope", { scope: "comments:create\tread" }),
  oauth("can_post_comments \"read\\twrite\"", "scope", { scope: "read\twrite" }),
  oauth("can_post_comments \"\\tcomments:create\"", "scope", { scope: "\tcomments:create" }),
  oauth("can_post_comments \"comments\\t:create\"", "scope", { scope: "comments\t:create" }),
  oauth("can_post_comments \"read\\tadmin\\twrite\"", "scope", { scope: "read\tadmin\twrite" }),
];

// GraphQL response bodies reused by the intake integration scenarios.
const issueNode = (id, identifier, title, teamId, projectId) => ({
  id,
  identifier,
  number: 1,
  title,
  description: "d",
  url: `https://linear.app/x/${identifier}`,
  priority: 2,
  priorityLabel: "High",
  labels: { nodes: [{ id: "l1", name: "bug" }] },
  state: { id: "s1", name: "In Progress", type: "started" },
  team: { id: teamId, key: "ENG", name: "Eng" },
  project: projectId == null ? null : { id: projectId },
  assignee: { id: "u9", name: "Ann", displayName: "ann", email: "a@x", avatarUrl: null },
  creator: null,
  createdAt: "2026-01-01T00:00:00.000Z",
  updatedAt: "2026-01-02T00:00:00.000Z",
  archivedAt: null,
});
const noPage = { hasNextPage: false, endCursor: null };
const projectsBody = { data: { projects: { nodes: [
  { id: "p1", name: "Proj p1", state: "started", teams: { nodes: [{ id: "t1", key: "ENG", name: "Eng" }] } },
  { id: "p2", name: "Proj p2", state: "started", teams: { nodes: [{ id: "t1", key: "ENG", name: "Eng" }] } },
], pageInfo: noPage } } };
const teamsBody = { data: { teams: { nodes: [
  { id: "t1", key: "ENG", name: "Eng" },
  { id: "t2", key: "OPS", name: "Ops" },
], pageInfo: noPage } } };
const issuesBody = (nodes) => ({ data: { issues: { nodes, pageInfo: noPage } } });
const SOURCES_BODY = ok(projectsBody);
const TEAMS_BODY = ok(teamsBody);

// Step builders for the integration scenarios.
const freshStart = (id, call) => ({ op: "start", id, call });
const settle = (id) => ({ op: "settle", id });
const release = (gate) => ({ op: "release", gate });
const freshCall = (id, connection, orgId = ORG) => freshStart(id, { fn: "getFreshAccessToken", orgId, connection });
const SOURCES_CALL = (orgId = ORG) => ({ fn: "intake.listSources", orgId });
const ITEMS_CALL = (sourceIds, orgId = ORG) => ({ fn: "intake.listItems", orgId, sourceIds });
const DISPATCH_CALL = (externalSource, orgId = ORG) => ({ fn: "resolveIntakeDispatch", orgId, externalSource });
const TEAM = "linear-team:t1";

const INTEGRATION_SCENARIOS = [
  // Two callers race for the same org while the first exchange is gated: the second
  // joins the first's flight, so Linear sees ONE exchange and both callers share it.
  {
    name: "concurrent_refresh_two_callers_share_one_exchange",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", EXPIRED) } },
    fetch: { "fetch.token": [{ ...REFRESH_OK, gate: "refresh" }] },
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      freshStart("B", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      release("refresh"),
      settle("A"),
      settle("B"),
    ],
  },
  {
    name: "concurrent_refresh_three_callers_share_one_exchange",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", EXPIRED) } },
    fetch: { "fetch.token": [{ ...REFRESH_OK, gate: "refresh" }] },
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      freshStart("B", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      freshStart("C", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      release("refresh"),
      settle("A"),
      settle("B"),
      settle("C"),
    ],
  },
  // A rejected refresh ends the shared flight with reauthorization for every caller.
  {
    name: "concurrent_refresh_all_share_reauth_on_400",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", EXPIRED) } },
    fetch: { "fetch.token": [{ status: 400, body: { error: "invalid_grant" }, gate: "refresh" }] },
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      freshStart("B", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      release("refresh"),
      settle("A"),
      settle("B"),
    ],
  },
  // Two orgs never share a flight: each refreshes its own row, sequentially.
  {
    name: "concurrent_refresh_distinct_orgs_refresh_independently",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", EXPIRED), org2: row("tok-a", "rt-1", EXPIRED) } },
    fetch: {
      "fetch.token": [
        ok({ access_token: "tok-new-1", refresh_token: "rt-2", expires_in: 3600, scope: "read,comments:create" }),
        ok({ access_token: "tok-new-2", refresh_token: "rt-2", expires_in: 3600, scope: "read,comments:create" }),
      ],
    },
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      settle("A"),
      freshStart("B", { fn: "getFreshAccessToken", orgId: "org2", connection: conn("org2", "tok-a", "rt-1", EXPIRED) }),
      settle("B"),
    ],
  },
  // After the first caller refreshes, the row is fresh; a later caller re-reads it
  // and reuses the freshened token instead of exchanging a second time.
  {
    name: "concurrent_refresh_later_caller_reuses_freshened_row",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", EXPIRED) } },
    fetch: { "fetch.token": [REFRESH_OK] },
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      settle("A"),
      freshStart("B", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      settle("B"),
    ],
  },
  // A missing row ends every caller with reauthorization before any exchange.
  {
    name: "concurrent_refresh_missing_row_reauths_both",
    setup: { nowMs: NOW, rows: {} },
    fetch: {},
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      freshStart("B", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      settle("A"),
      settle("B"),
    ],
  },
  // Without a refresh token neither caller can refresh; both reauth without a read.
  {
    name: "concurrent_refresh_no_refresh_token_reauths_both",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", null, EXPIRED) } },
    fetch: {},
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", null, EXPIRED) }),
      freshStart("B", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", null, EXPIRED) }),
      settle("A"),
      settle("B"),
    ],
  },
  // The stored row is already fresh, so both callers reuse its token with no exchange.
  {
    name: "concurrent_refresh_stored_row_already_fresh_returns_stored",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-other", "rt-9", FRESH) } },
    fetch: {},
    steps: [
      freshStart("A", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      freshStart("B", { fn: "getFreshAccessToken", orgId: ORG, connection: conn(ORG, "tok-a", "rt-1", EXPIRED) }),
      settle("A"),
      settle("B"),
    ],
  },
];

// The intake integration scenarios: the connection is loaded, the token refreshed when
// needed, then the GraphQL intake queries run through the real integration.
INTEGRATION_SCENARIOS.push(
  {
    name: "intake_list_sources_fresh_connection",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", FRESH) } },
    fetch: { "fetch.graphql": [SOURCES_BODY, TEAMS_BODY] },
    steps: [freshStart("S", SOURCES_CALL()), settle("S")],
  },
  {
    name: "intake_list_sources_refreshes_then_lists",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", EXPIRED) } },
    fetch: { "fetch.token": [REFRESH_OK], "fetch.graphql": [SOURCES_BODY, TEAMS_BODY] },
    steps: [freshStart("S", SOURCES_CALL()), settle("S")],
  },
  {
    name: "intake_list_sources_no_connection_returns_empty",
    setup: { nowMs: NOW, rows: {} },
    fetch: {},
    steps: [freshStart("S", SOURCES_CALL()), settle("S")],
  },
  {
    name: "intake_list_items_first_page",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", FRESH) } },
    fetch: { "fetch.graphql": [ok(issuesBody([issueNode("iY", "ENG-11", "Title ENG-11", "t1", null)]))] },
    steps: [freshStart("S", ITEMS_CALL([TEAM])), settle("S")],
  },
  {
    name: "intake_list_items_empty_sources_returns_empty_page",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", FRESH) } },
    fetch: {},
    steps: [freshStart("S", ITEMS_CALL([])), settle("S")],
  },
  {
    name: "intake_list_items_no_connection_returns_empty_page",
    setup: { nowMs: NOW, rows: {} },
    fetch: {},
    steps: [freshStart("S", ITEMS_CALL([TEAM])), settle("S")],
  },
  {
    name: "intake_resolve_dispatch_issue_returns_connection",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", FRESH) } },
    fetch: {},
    steps: [freshStart("S", DISPATCH_CALL({ type: "issue", externalId: "i1" })), settle("S")],
  },
  {
    name: "intake_resolve_dispatch_non_issue_returns_null",
    setup: { nowMs: NOW, rows: { [ORG]: row("tok-a", "rt-1", FRESH) } },
    fetch: {},
    steps: [freshStart("S", DISPATCH_CALL({ type: "pull-request", externalId: "2" })), settle("S")],
  },
);

// ------------------------------------------------------------------ main ----
const oauthResults = [];
for (const scenario of OAUTH_SCENARIOS) oauthResults.push(await runOAuthScenario(scenario));
if (new Set(oauthResults.map((s) => s.name)).size !== oauthResults.length) {
  throw new Error("duplicate oauth scenario names");
}
const integrationResults = [];
for (const spec of INTEGRATION_SCENARIOS) integrationResults.push(await runIntegrationScenario(spec));
if (new Set(integrationResults.map((s) => s.name)).size !== integrationResults.length) {
  throw new Error("duplicate integration scenario names");
}

const capturedFrom = (file) => ({
  file,
  package: "@mastra/factory",
  version,
  runtime: `node ${process.version}`,
  driver: "tests/capture_linear.mjs",
});
const writeFixture = (file, body) =>
  writeFileSync(join(FIXTURES, file), `${JSON.stringify(body, null, 1)}\n`);
writeFixture("linear-oauth.json", {
  capturedFrom: capturedFrom(
    "dist/integrations/linear/integration.js (LinearIntegration OAuth: buildAuthorizeUrl, exchangeOAuthCode, getFreshAccessToken, canPostComments)",
  ),
  scenarioCount: oauthResults.length,
  scenarios: oauthResults,
});
writeFixture("linear-integration.json", {
  capturedFrom: capturedFrom(
    "dist/integrations/linear/integration.js (LinearIntegration: getFreshAccessToken single-flight, intake.listSources/listItems, #resolveIntakeDispatch) with graphql.js",
  ),
  scenarioCount: integrationResults.length,
  scenarios: integrationResults,
});
console.log(`oauth ${oauthResults.length} + integration ${integrationResults.length} scenarios -> tests/fixtures/`);
