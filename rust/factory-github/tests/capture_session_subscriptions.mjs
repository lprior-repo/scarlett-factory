import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const DIST =
  process.env.FACTORY_DIST ??
  join(
    dirname(fileURLToPath(import.meta.url)),
    "..",
    "..",
    "..",
    "node_modules",
    "@mastra",
    "factory",
    "dist",
  );
const {
  subscribeCurrentSessionToPullRequest,
  unsubscribeCurrentSessionFromPullRequest,
} = await import(
  pathToFileURL(
    join(DIST, "integrations", "github", "session-subscriptions.js"),
  ).href
);

const ORG = "org-a";
const PROJECT = "fp-1";
const USER = { workosId: "wk-1", id: "u-1", organizationId: ORG };

const baseSession = () => ({
  orgId: ORG,
  userId: "wk-1",
  user: USER,
  controller: {
    threadId: "th-1",
    sessionId: "ctrl-1",
    session: { id: "sess-1", ownerId: "owner-1" },
    factoryProjectId: PROJECT,
  },
});

const baseWorld = () => ({
  sessions: {
    "ctrl-1": {
      orgId: ORG,
      factoryProjectId: PROJECT,
      projectRepositoryId: "link-1",
      sessionId: "ctrl-1",
      branch: "feature-x",
    },
  },
  connections: {
    "conn-1": {
      id: "conn-1",
      integrationId: "github",
      installationId: "inst-1",
      factoryProjectId: PROJECT,
    },
  },
  projectRepositories: {
    "link-1": {
      id: "link-1",
      connectionId: "conn-1",
      repositoryId: "repo-1",
      inEnvironment: true,
      position: 0,
      factoryProjectId: PROJECT,
      createdAtMs: 1000,
    },
  },
  repositories: { "repo-1": { id: "repo-1", externalId: "123", slug: "acme/widgets" } },
  installations: { "inst-1": { id: "inst-1", externalId: "456" } },
  rows: [],
  pullRequest: { baseRepoId: "123", headRef: "feature-y" },
  fail: null,
});

const world = (overrides = {}) => ({ ...baseWorld(), ...overrides });

const failOf = (worldState, op) => {
  const fail = worldState.fail;
  return fail !== null && fail.op === op ? new Error(fail.message ?? `${op} failed`) : null;
};

const sourceBoundary = (worldState, calls) => ({
  integrationId: "github",
  sessions: {
    getBySessionId: async (sessionId) => {
      calls.push({ op: "sessions.getBySessionId", args: [sessionId] });
      const error = failOf(worldState, "sessions.getBySessionId");
      if (error) throw error;
      const row = worldState.sessions?.[sessionId];
      return row === undefined ? undefined : structuredClone(row);
    },
  },
  connections: {
    list: async ({ orgId, factoryProjectId }) => {
      calls.push({ op: "connections.list", args: [{ orgId, factoryProjectId }] });
      const error = failOf(worldState, "connections.list");
      if (error) throw error;
      return structuredClone(
        Object.values(worldState.connections ?? {}).filter(
          (connection) => connection.factoryProjectId === factoryProjectId,
        ),
      );
    },
    get: async ({ orgId, id }) => {
      calls.push({ op: "connections.get", args: [{ orgId, id }] });
      const error = failOf(worldState, "connections.get");
      if (error) throw error;
      const row = worldState.connections?.[id];
      return row === undefined ? undefined : structuredClone(row);
    },
  },
  projectRepositories: {
    listByProject: async ({ orgId, factoryProjectId }) => {
      calls.push({
        op: "projectRepositories.listByProject",
        args: [{ orgId, factoryProjectId }],
      });
      const error = failOf(worldState, "projectRepositories.listByProject");
      if (error) throw error;
      return structuredClone(
        Object.values(worldState.projectRepositories ?? {})
          .filter((link) => link.factoryProjectId === factoryProjectId)
          .map((link) => ({ ...structuredClone(link), createdAt: new Date(link.createdAtMs) })),
      );
    },
    get: async ({ orgId, id }) => {
      calls.push({ op: "projectRepositories.get", args: [{ orgId, id }] });
      const error = failOf(worldState, "projectRepositories.get");
      if (error) throw error;
      const row = worldState.projectRepositories?.[id];
      return row === undefined
        ? undefined
        : { ...structuredClone(row), createdAt: new Date(row.createdAtMs) };
    },
  },
  repositories: {
    get: async ({ orgId, id }) => {
      calls.push({ op: "repositories.get", args: [{ orgId, id }] });
      const error = failOf(worldState, "repositories.get");
      if (error) throw error;
      const row = worldState.repositories?.[id];
      return row === undefined ? undefined : structuredClone(row);
    },
  },
  installations: {
    get: async ({ orgId, id }) => {
      calls.push({ op: "installations.get", args: [{ orgId, id }] });
      const error = failOf(worldState, "installations.get");
      if (error) throw error;
      const row = worldState.installations?.[id];
      return row === undefined ? undefined : structuredClone(row);
    },
  },
  sessionRepositories: {
    upsert: async (upsert) => {
      calls.push({ op: "sessionRepositories.upsert", args: [structuredClone(upsert)] });
      const error = failOf(worldState, "sessionRepositories.upsert");
      if (error) throw error;
    },
  },
});

const githubBoundary = (worldState, calls) => ({
  getInstallationOctokit: (externalId) => {
    calls.push({ op: "getInstallationOctokit", args: [externalId] });
    return {
      pulls: {
        get: async ({ owner, repo, pull_number }) => {
          calls.push({
            op: "pulls.get",
            args: [{ owner, repo, pull_number }],
          });
          const error = failOf(worldState, "pulls.get");
          if (error) throw error;
          return {
            data: {
              base: { repo: { id: worldState.pullRequest.baseRepoId } },
              head: { ref: worldState.pullRequest.headRef },
            },
          };
        },
      },
    };
  },
});

const integrationBoundary = (worldState, calls) => ({
  subscriptions: {
    listByTarget: async (targetKey) => {
      calls.push({ op: "listByTarget", args: [targetKey] });
      const error = failOf(worldState, "listByTarget");
      if (error) throw error;
      return structuredClone(
        (worldState.rows ?? []).filter((row) => row.targetKey === targetKey),
      );
    },
    create: async (fields) => {
      calls.push({ op: "create", args: [structuredClone(fields)] });
      const error = failOf(worldState, "create");
      if (error) throw error;
      return {
        id: "created-1",
        orgId: fields.orgId,
        targetKey: fields.targetKey,
        sessionId: fields.sessionId,
        resourceId: fields.resourceId,
        threadId: fields.threadId,
        status: fields.status,
        data: fields.data,
      };
    },
    updateStatus: async (id, status) => {
      calls.push({ op: "updateStatus", args: [id, status] });
      const error = failOf(worldState, "updateStatus");
      if (error) throw error;
    },
    delete: async (id) => {
      calls.push({ op: "delete", args: [id] });
      const error = failOf(worldState, "delete");
      if (error) throw error;
    },
  },
});

const runCase = async (scenario) => {
  const calls = [];
  const warns = [];
  const worldState = world(scenario.world ?? {});
  const session = { ...baseSession(), ...scenario.session };
  const github = {
    sourceControlStorage: sourceBoundary(worldState, calls),
    ...githubBoundary(worldState, calls),
    integrationStorage: integrationBoundary(worldState, calls),
  };
  const requestContext = {
    get: (key) => {
      if (key === "controller") {
        const controller = session.controller;
        if (controller === null || controller === undefined) return undefined;
        return {
          threadId: controller.threadId,
          sessionId: controller.sessionId,
          session: { id: controller.session.id, ownerId: controller.session.ownerId },
          getState: () => ({ factoryProjectId: controller.factoryProjectId }),
        };
      }
      if (key === "user") return session.user;
      return undefined;
    },
  };
  const realConsole = globalThis.console;
  globalThis.console = {
    warn: (message, data) => warns.push({ message, data: structuredClone(data ?? null) }),
  };
  let result;
  try {
    const value =
      scenario.op === "subscribe"
        ? await subscribeCurrentSessionToPullRequest(
            requestContext,
            scenario.input.pullRequest,
            scenario.input.source ?? "explicit-tool",
            github,
          )
        : await unsubscribeCurrentSessionFromPullRequest(
            requestContext,
            scenario.input.pullRequest,
            github,
          );
    result = value === undefined ? { kind: "undefined" } : { kind: "value", value };
  } catch (thrown) {
    result = { kind: "error", message: thrown?.message ?? String(thrown) };
  } finally {
    globalThis.console = realConsole;
  }
  return { ...scenario, session, world: worldState, calls, warns, result };
};

const SCENARIOS = [
  {
    name: "subscribe_url_explicit_happy",
    op: "subscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/42", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_number_own_repo",
    op: "subscribe",
    input: { pullRequest: 7, source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_digit_string_coercion",
    op: "subscribe",
    input: { pullRequest: " 007 ", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_number_not_filed",
    op: "subscribe",
    input: { pullRequest: 7, source: "explicit-tool" },
    world: {
      sessions: {
        "ctrl-1": {
          orgId: ORG,
          factoryProjectId: PROJECT,
          projectRepositoryId: null,
          sessionId: "ctrl-1",
          branch: "feature-x",
        },
      },
    },
  },
  {
    name: "subscribe_url_foreign_repo",
    op: "subscribe",
    input: { pullRequest: "https://github.com/other/project/pull/9", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_url_case_and_trailing_slash",
    op: "subscribe",
    input: { pullRequest: "  HTTPS://GitHub.com/Acme/Widgets/pull/9/ ", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_url_not_canonical",
    op: "subscribe",
    input: { pullRequest: "https://gitlab.com/acme/widgets/pull/9", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_auto_foreign_url_warn_noop",
    op: "subscribe",
    input: { pullRequest: "https://github.com/other/project/pull/9", source: "auto-gh-pr-create" },
    world: {},
  },
  {
    name: "subscribe_auto_unauthenticated_noop",
    op: "subscribe",
    input: { pullRequest: 42, source: "auto-gh-pr-create" },
    session: { controller: null, orgId: null, userId: null },
    world: {},
  },
  {
    name: "subscribe_auto_non_url_string",
    op: "subscribe",
    input: { pullRequest: "not-a-url", source: "auto-gh-pr-create" },
    world: {},
  },
  {
    name: "subscribe_verification_mismatch",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { pullRequest: { baseRepoId: "999", headRef: "feature-y" } },
  },
  {
    name: "subscribe_invalid_slug",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { repositories: { "repo-1": { id: "repo-1", externalId: "123", slug: "widgetrepo" } } },
  },
  {
    name: "subscribe_head_branch_upsert",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { pullRequest: { baseRepoId: "123", headRef: "feature-x" } },
  },
  {
    name: "subscribe_existing_closed_row_reopen",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: {
      rows: [
        {
          id: "row-1",
          orgId: ORG,
          targetKey: "change-request:456:123:42",
          sessionId: "sess-1",
          resourceId: PROJECT,
          threadId: "th-1",
          status: "closed",
          data: {},
        },
      ],
    },
  },
  {
    name: "subscribe_existing_open_row_noop",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: {
      rows: [
        {
          id: "row-1",
          orgId: ORG,
          targetKey: "change-request:456:123:42",
          sessionId: "sess-1",
          resourceId: PROJECT,
          threadId: "th-1",
          status: "open",
          data: {},
        },
      ],
    },
  },
  {
    name: "subscribe_installation_missing",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { installations: {} },
  },
  {
    name: "subscribe_env_link_connection_missing_warn",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { connections: {} },
  },
  {
    name: "subscribe_env_link_repository_missing_warn",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { repositories: {} },
  },
  {
    name: "subscribe_connection_wrong_integration_own_append",
    op: "subscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/19", source: "explicit-tool" },
    world: {
      connections: {
        "conn-1": {
          id: "conn-1",
          integrationId: "gitlab",
          installationId: "inst-1",
          factoryProjectId: PROJECT,
        },
      },
    },
  },
  {
    name: "subscribe_env_sort_order",
    op: "subscribe",
    input: { pullRequest: 5, source: "explicit-tool" },
    world: {
      connections: {
        "conn-1": {
          id: "conn-1",
          integrationId: "github",
          installationId: "inst-1",
          factoryProjectId: PROJECT,
        },
        "conn-2": {
          id: "conn-2",
          integrationId: "github",
          installationId: "inst-2",
          factoryProjectId: PROJECT,
        },
      },
      projectRepositories: {
        "link-1": {
          id: "link-1",
          connectionId: "conn-1",
          repositoryId: "repo-1",
          inEnvironment: true,
          position: 2,
          factoryProjectId: PROJECT,
          createdAtMs: 2000,
        },
        "link-2": {
          id: "link-2",
          connectionId: "conn-2",
          repositoryId: "repo-2",
          inEnvironment: true,
          position: 1,
          factoryProjectId: PROJECT,
          createdAtMs: 1000,
        },
      },
      repositories: {
        "repo-1": { id: "repo-1", externalId: "123", slug: "acme/widgets" },
        "repo-2": { id: "repo-2", externalId: "124", slug: "acme/other" },
      },
    },
  },
  {
    name: "subscribe_own_link_appended_out_of_env",
    op: "subscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/21", source: "explicit-tool" },
    world: {
      projectRepositories: {
        "link-1": {
          id: "link-1",
          connectionId: "conn-1",
          repositoryId: "repo-1",
          inEnvironment: false,
          position: 0,
          factoryProjectId: PROJECT,
          createdAtMs: 1000,
        },
      },
    },
  },
  {
    name: "subscribe_no_session_row_url",
    op: "subscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/13", source: "explicit-tool" },
    world: { sessions: {}, pullRequest: { baseRepoId: "123", headRef: "feature-x" } },
  },
  {
    name: "subscribe_ownership_org_mismatch",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: {
      sessions: {
        "ctrl-1": {
          orgId: "org-b",
          factoryProjectId: PROJECT,
          projectRepositoryId: "link-1",
          sessionId: "ctrl-1",
          branch: "feature-x",
        },
      },
    },
  },
  {
    name: "subscribe_ownership_project_mismatch",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: {
      sessions: {
        "ctrl-1": {
          orgId: ORG,
          factoryProjectId: "fp-2",
          projectRepositoryId: "link-1",
          sessionId: "ctrl-1",
          branch: "feature-x",
        },
      },
    },
  },
  {
    name: "subscribe_auth_missing_user",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    session: { user: null, orgId: null, userId: null },
    world: {},
  },
  {
    name: "subscribe_auth_missing_thread",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    session: {
      controller: {
        threadId: null,
        sessionId: "ctrl-1",
        session: { id: "sess-1", ownerId: "owner-1" },
        factoryProjectId: PROJECT,
      },
    },
    world: {},
  },
  {
    name: "subscribe_auth_missing_project",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    session: {
      controller: {
        threadId: "th-1",
        sessionId: "ctrl-1",
        session: { id: "sess-1", ownerId: "owner-1" },
        factoryProjectId: null,
      },
    },
    world: {},
  },
  {
    name: "subscribe_base_repo_id_numeric",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { pullRequest: { baseRepoId: 123, headRef: "feature-y" } },
  },
  {
    name: "subscribe_large_number_js_string",
    op: "subscribe",
    input: { pullRequest: "99999999999999999999", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_auto_upsert_source",
    op: "subscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/30", source: "auto-gh-pr-create" },
    world: { pullRequest: { baseRepoId: "123", headRef: "feature-x" } },
  },
  {
    name: "subscribe_fail_port",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { fail: { op: "connections.list", message: "connections.list failed" } },
  },
  {
    name: "unsubscribe_happy_with_rows_no_verify",
    op: "unsubscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/42", source: "explicit-tool" },
    world: {
      pullRequest: { baseRepoId: "123", headRef: "feature-x" },
      rows: [
        {
          id: "row-1",
          orgId: ORG,
          targetKey: "change-request:456:123:42",
          sessionId: "sess-1",
          resourceId: PROJECT,
          threadId: "th-1",
          status: "open",
          data: {},
        },
        {
          id: "row-2",
          orgId: ORG,
          targetKey: "change-request:456:123:42",
          sessionId: "sess-1",
          resourceId: PROJECT,
          threadId: "th-1",
          status: "open",
          data: {},
        },
      ],
    },
  },
  {
    name: "unsubscribe_numeric_no_rows",
    op: "unsubscribe",
    input: { pullRequest: 7, source: "explicit-tool" },
    world: {},
  },
  {
    name: "unsubscribe_url_foreign_repo",
    op: "unsubscribe",
    input: { pullRequest: "https://github.com/other/project/pull/9", source: "explicit-tool" },
    world: {},
  },
  {
    name: "unsubscribe_auth_gate",
    op: "unsubscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    session: { controller: null, orgId: null, userId: null },
    world: {},
  },
  {
    name: "unsubscribe_ownership_gate",
    op: "unsubscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: {
      sessions: {
        "ctrl-1": {
          orgId: "org-b",
          factoryProjectId: PROJECT,
          projectRepositoryId: "link-1",
          sessionId: "ctrl-1",
          branch: "feature-x",
        },
      },
    },
  },
  {
    name: "unsubscribe_no_session_row_url",
    op: "unsubscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/13", source: "explicit-tool" },
    world: { sessions: {} },
  },
  {
    name: "subscribe_installation_external_id_radix",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { installations: { "inst-1": { id: "inst-1", externalId: "0x1f" } } },
  },
  {
    name: "subscribe_installation_external_id_whitespace",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { installations: { "inst-1": { id: "inst-1", externalId: " 456 " } } },
  },
  {
    name: "subscribe_installation_external_id_non_numeric",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { installations: { "inst-1": { id: "inst-1", externalId: "abc" } } },
  },
  {
    name: "subscribe_digit_string_negative",
    op: "subscribe",
    input: { pullRequest: "-42", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_digit_string_scientific",
    op: "subscribe",
    input: { pullRequest: "1e3", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_url_extra_segment",
    op: "subscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/42/extra", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_url_zero_number",
    op: "subscribe",
    input: { pullRequest: "https://github.com/acme/widgets/pull/0", source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_digit_string_overflows_to_infinity",
    op: "subscribe",
    input: { pullRequest: "9".repeat(400), source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_url_number_overflows_to_infinity",
    op: "subscribe",
    input: { pullRequest: `https://github.com/acme/widgets/pull/${"9".repeat(400)}`, source: "explicit-tool" },
    world: {},
  },
  {
    name: "subscribe_installation_external_id_radix_rounds_once",
    op: "subscribe",
    input: { pullRequest: 42, source: "explicit-tool" },
    world: { installations: { "inst-1": { id: "inst-1", externalId: "0x1000000000000081" } } },
  },
];

const captured = [];
for (const scenario of SCENARIOS) captured.push(await runCase(scenario));
console.log(JSON.stringify(captured, null, 2));