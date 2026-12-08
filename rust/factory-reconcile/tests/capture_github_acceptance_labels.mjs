// Capture driver: runs the installed `reconcileGithubAcceptanceLabels` and `resolveRepository`
// (`dist/integrations/github/acceptance-labels.js`) over synthetic source-control, GitHub label
// and console boundaries, and prints `tests/fixtures/github_acceptance_labels_capture.json`.
//
//   MASTRA_LAB=/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules \
//     /home/lewis/.local/share/mise/installs/node/24.14.0/bin/node \
//     tests/capture_github_acceptance_labels.mjs \
//     > tests/fixtures/github_acceptance_labels_capture.json
//
// A row's `calls` is the ordered boundary journal (one entry per original call, with the exact
// scope the original passed); `warns` is every `console.warn(message, error)` the original wrote;
// `result` is `resolveRepository`'s return (`{installationId, slug}` or `null` for `undefined`)
// and `error` its thrown `{status, message}`. `reconcileGithubAcceptanceLabels` is void, so its
// `result`/`error` are `null` and its observable outcome is `calls` plus `warns`. The Rust replay
// feeds `input`, `source` and `github` verbatim and compares all four.
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const LAB = process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab/node_modules");
const { reconcileGithubAcceptanceLabels, resolveRepository } = await import(
  pathToFileURL(join(LAB, "@mastra/factory/dist/integrations/github/acceptance-labels.js")).href
);

const makeError = ({ status, message }) => {
  const error = new Error(message ?? "");
  if (status !== undefined) error.status = status;
  return error;
};

const errOf = (source, key) => {
  const entry = source.errors?.[key];
  return entry === undefined ? null : makeError(entry);
};

// The source-control boundary: one entry per original call, in walk order, sharing `calls`.
const sourceBoundary = (source, calls) => ({
  connections: {
    list: async ({ orgId, factoryProjectId }) => {
      calls.push({ op: "connections.list", args: { orgId, factoryProjectId } });
      const error = errOf(source, "connections.list");
      if (error) throw error;
      return structuredClone(source.connections ?? []);
    },
  },
  installations: {
    get: async ({ orgId, id }) => {
      calls.push({ op: "installations.get", args: { orgId, id } });
      const error = errOf(source, `installations.get:${id}`);
      if (error) throw error;
      const row = source.installations?.[id];
      return row === undefined ? undefined : structuredClone(row);
    },
  },
  projectRepositories: {
    list: async ({ orgId, connectionId }) => {
      calls.push({ op: "projectRepositories.list", args: { orgId, connectionId } });
      const error = errOf(source, `projectRepositories.list:${connectionId}`);
      if (error) throw error;
      return structuredClone(source.links?.[connectionId] ?? []);
    },
  },
  repositories: {
    get: async ({ orgId, id }) => {
      calls.push({ op: "repositories.get", args: { orgId, id } });
      const error = errOf(source, `repositories.get:${id}`);
      if (error) throw error;
      const row = source.repositories?.[id];
      return row === undefined ? undefined : structuredClone(row);
    },
  },
});

// The GitHub label boundary: the single write the acceptance gesture performs.
const githubBoundary = (github, calls) => ({
  removeIssueLabel: async (installationId, repoFullName, issueNumber, label) => {
    calls.push({ op: "removeIssueLabel", args: [installationId, repoFullName, issueNumber, label] });
    const config = github.removeLabel;
    if (config !== undefined && !config.ok) throw makeError(config);
  },
});

const ORG = "org-a";
const PROJECT = "fp-1";

// One connection whose installation and repository resolve to external id 123 / installation 456.
const resolving = (overrides = {}) => ({
  connections: [{ id: "conn-1", installationId: "inst-1" }],
  installations: { "inst-1": { externalId: "456" } },
  links: { "conn-1": [{ repositoryId: "repo-1" }] },
  repositories: { "repo-1": { externalId: "123", slug: "acme/widgets" } },
  ...overrides,
});

const githubIssue = (metadata, id = "wi-1") => ({
  id,
  factoryProjectId: PROJECT,
  externalSource: { integrationId: "github", type: "issue" },
  workItem: { metadata },
});

const SCENARIOS = [
  // ---- resolveRepository: resolution, JS numeric coercion, absent rows, scopes ----
  {
    name: "resolve_single_connection",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_js_numeric_external_id_coercion",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({
      installations: { "inst-1": { externalId: " 0x1C8 " } },
      repositories: { "repo-1": { externalId: "0123", slug: "acme/widgets" } },
    }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_absent_installation_skips_connection",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({ installations: {} }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_absent_repository_skips_link",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({
      links: { "conn-1": [{ repositoryId: "repo-1" }, { repositoryId: "repo-2" }] },
      repositories: { "repo-2": { externalId: "123", slug: "acme/widgets" } },
    }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_external_id_mismatch_skips_link",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({
      links: { "conn-1": [{ repositoryId: "repo-1" }, { repositoryId: "repo-2" }] },
      repositories: {
        "repo-1": { externalId: "999", slug: "acme/other" },
        "repo-2": { externalId: "123", slug: "acme/widgets" },
      },
    }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_no_match_returns_undefined",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({ repositories: { "repo-1": { externalId: "999", slug: "acme/other" } } }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_first_invalid_installation_returns_immediately",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({
      installations: { "inst-1": { externalId: "abc" } },
      links: { "conn-1": [{ repositoryId: "repo-1" }, { repositoryId: "repo-2" }] },
      repositories: {
        "repo-1": { externalId: "123", slug: "acme/widgets" },
        "repo-2": { externalId: "123", slug: "acme/second" },
      },
    }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_multiple_connections_second_matches",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: {
      connections: [
        { id: "conn-1", installationId: "inst-1" },
        { id: "conn-2", installationId: "inst-2" },
      ],
      installations: {
        "inst-1": { externalId: "456" },
        "inst-2": { externalId: "789" },
      },
      links: {
        "conn-1": [{ repositoryId: "repo-1" }],
        "conn-2": [{ repositoryId: "repo-2" }],
      },
      repositories: {
        "repo-1": { externalId: "999", slug: "acme/other" },
        "repo-2": { externalId: "123", slug: "acme/widgets" },
      },
    },
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_no_connections",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: { connections: [] },
    github: { removeLabel: { ok: true } },
  },
  // ---- resolveRepository: read errors propagate (the reconcile, not the walk, suppresses) ----
  {
    name: "resolve_connection_read_error",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({ errors: { "connections.list": { status: 500, message: "boom" } } }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_installation_read_error_no_status",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({ errors: { "installations.get:inst-1": { message: "net" } } }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "resolve_read_404_propagates",
    fn: "resolveRepository",
    input: { orgId: ORG, factoryProjectId: PROJECT, externalRepositoryId: 123 },
    source: resolving({ errors: { "installations.get:inst-1": { status: 404, message: "gone" } } }),
    github: { removeLabel: { ok: true } },
  },
  // ---- reconcile: source filter and metadata early refusals ----
  {
    name: "accept_source_filter_non_github",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: {
        id: "wi-1",
        factoryProjectId: PROJECT,
        externalSource: { integrationId: "gitlab", type: "issue" },
        workItem: { metadata: { githubRepositoryId: 123, githubIssueNumber: 7 } },
      },
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_source_filter_absent_source",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: {
        id: "wi-1",
        factoryProjectId: PROJECT,
        externalSource: null,
        workItem: { metadata: { githubRepositoryId: 123, githubIssueNumber: 7 } },
      },
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_source_filter_non_issue_type",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: {
        id: "wi-1",
        factoryProjectId: PROJECT,
        externalSource: { integrationId: "github", type: "pull_request" },
        workItem: { metadata: { githubRepositoryId: 123, githubIssueNumber: 7 } },
      },
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_source_filter_missing_integration_id",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: {
        id: "wi-1",
        factoryProjectId: PROJECT,
        externalSource: { type: "issue" },
        workItem: { metadata: { githubRepositoryId: 123, githubIssueNumber: 7 } },
      },
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_metadata_missing_repository_id",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubIssueNumber: 7 }),
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_metadata_missing_issue_number",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123 }),
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_metadata_non_numeric_repository_id",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: "123", githubIssueNumber: 7 }),
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_metadata_null_metadata",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: {
        id: "wi-1",
        factoryProjectId: PROJECT,
        externalSource: { integrationId: "github", type: "issue" },
        workItem: { metadata: null },
      },
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_issue_number_zero",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 0 }),
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_issue_number_negative",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: -2 }),
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  // ---- reconcile: success, exact label, call order ----
  {
    name: "accept_success_removes_label",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 7 }),
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_issue_number_exactly_one",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 1 }),
    },
    source: resolving(),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_no_match_silent",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 7 }),
    },
    source: resolving({ repositories: { "repo-1": { externalId: "999", slug: "acme/other" } } }),
    github: { removeLabel: { ok: true } },
  },
  // ---- reconcile: 404 suppression on read and write ----
  {
    name: "accept_resolve_read_404_suppressed",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 7 }),
    },
    source: resolving({ errors: { "installations.get:inst-1": { status: 404, message: "gone" } } }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_write_404_suppressed",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 7 }),
    },
    source: resolving(),
    github: { removeLabel: { status: 404, message: "gone" } },
  },
  // ---- reconcile: other read/write warnings ----
  {
    name: "accept_write_other_warning",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 7 }, "wi-9"),
    },
    source: resolving(),
    github: { removeLabel: { status: 500, message: "boom" } },
  },
  {
    name: "accept_read_other_warning_no_status",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 7 }),
    },
    source: resolving({ errors: { "connections.list": { message: "net" } } }),
    github: { removeLabel: { ok: true } },
  },
  {
    name: "accept_read_403_warning",
    fn: "reconcileGithubAcceptanceLabels",
    input: {
      orgId: ORG,
      factoryProjectId: PROJECT,
      item: githubIssue({ githubRepositoryId: 123, githubIssueNumber: 7 }),
    },
    source: resolving({
      errors: { "installations.get:inst-1": { status: 403, message: "forbidden" } },
    }),
    github: { removeLabel: { ok: true } },
  },
];

const scenarios = [];
for (const scenario of SCENARIOS) {
  const calls = [];
  const warns = [];
  const source = sourceBoundary(scenario.source, calls);
  const github = githubBoundary(scenario.github, calls);
  const realConsole = globalThis.console;
  globalThis.console = {
    warn: (message, error) => {
      warns.push({ message, error: { status: error?.status ?? null, message: error?.message } });
    },
  };
  let result = null;
  let error = null;
  try {
    if (scenario.fn === "resolveRepository") {
      const value = await resolveRepository(
        source,
        scenario.input.orgId,
        scenario.input.factoryProjectId,
        scenario.input.externalRepositoryId,
      );
      result = value === undefined ? null : { installationId: value.installationId, slug: value.slug };
    } else {
      await reconcileGithubAcceptanceLabels(github, source, scenario.input);
    }
  } catch (thrown) {
    error = { status: thrown?.status ?? null, message: thrown?.message };
  } finally {
    globalThis.console = realConsole;
  }
  scenarios.push({ ...scenario, calls, warns, result, error });
}

console.log(JSON.stringify(scenarios, null, 2));