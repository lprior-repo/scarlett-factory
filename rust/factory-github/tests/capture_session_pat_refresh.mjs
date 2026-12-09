import { join } from "node:path";
import { pathToFileURL } from "node:url";

const DIST = process.env.FACTORY_DIST;
if (!DIST) throw new Error("FACTORY_DIST is required");
const { createGithubSubscriptionTools } = await import(
  pathToFileURL(join(DIST, "integrations", "github", "session-subscriptions.js")).href
);
const KEYS = {
  injector: "factoryGithubTokenInjector",
  resolver: "factoryGithubTokenInjectorResolver",
  target: "factoryGithubRefreshTarget",
  kind: "factoryGithubPatKind",
};
const DEFAULT_TARGET = { orgId: "org-fixture", repositoryId: "repo-fixture" };
const scenarios = [
  {
    scenario: "missing_registration_precedes_target_selection",
    given: {
      request: {
        injectorMode: "missing",
        target: DEFAULT_TARGET,
        patKind: "reviewer",
        hasMint: true,
        mintToken: "fixture-mint-token",
      },
      provider: {
        settings: { reviewerPat: "fixture-reviewer-pat" },
        repositoryToken: "fixture-repository-token",
      },
    },
  },
  {
    scenario: "missing_target_stops_before_pat_lookup",
    given: {
      request: {
        injectorMode: "direct",
        target: null,
        patKind: "reviewer",
        hasMint: false,
      },
      provider: { settings: { reviewerPat: "fixture-reviewer-pat" } },
    },
  },
  {
    scenario: "reviewer_pat_preempts_mint_and_repository_access",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "reviewer",
        hasMint: true,
        mintToken: "fixture-mint-token",
      },
      provider: {
        settings: {
          reviewerPat: "fixture-reviewer-pat",
          pat: "fixture-worker-pat",
        },
        repositoryToken: "fixture-repository-token",
      },
    },
  },
  {
    scenario: "pat_storage_failure_falls_back_to_target_mint",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "default",
        hasMint: true,
        mintToken: "fixture-mint-token",
      },
      provider: {
        settingsError: "fixture storage failure",
        repositoryToken: "fixture-repository-token",
      },
    },
  },
  {
    scenario: "mint_failure_is_propagated",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "default",
        hasMint: true,
        mintError: "fixture mint failure",
      },
      provider: { settings: null },
    },
  },
  {
    scenario: "repository_access_token_is_injected_after_pat_miss",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "default",
        hasMint: false,
      },
      provider: { settings: null, repositoryToken: "fixture-repository-token" },
    },
  },
  {
    scenario: "repository_provider_failure_is_propagated",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "default",
        hasMint: false,
      },
      provider: { settings: null, repositoryError: "fixture repository provider failure" },
    },
  },
  {
    scenario: "repository_access_without_token_is_rejected",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "default",
        hasMint: false,
      },
      provider: { settings: null, repositoryToken: null },
    },
  },
  {
    scenario: "resolver_without_injector_fails_at_invocation",
    given: {
      request: {
        injectorMode: "resolver_none",
        target: DEFAULT_TARGET,
        patKind: "reviewer",
        hasMint: false,
      },
      provider: { settings: { reviewerPat: "fixture-reviewer-pat" } },
    },
  },
  {
    scenario: "injector_failure_is_propagated",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "reviewer",
        hasMint: false,
        injectorError: "fixture injector failure",
      },
      provider: { settings: { reviewerPat: "fixture-reviewer-pat" } },
    },
  },
  {
    scenario: "repository_access_empty_token_is_rejected",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "default",
        hasMint: false,
      },
      provider: {
        settings: null,
        repositoryAccess: { authorization: { token: "" } },
      },
    },
  },
  {
    scenario: "empty_target_mint_token_remains_injectable",
    given: {
      request: {
        injectorMode: "direct",
        target: DEFAULT_TARGET,
        patKind: "default",
        hasMint: true,
        mintToken: "",
      },
      provider: { settings: null },
    },
  },
];

const capture = async ({ scenario, given }) => {
  const { request, provider } = given;
  const events = [];
  const createTarget = (target) =>
    target
      ? {
          ...target,
          ...(request.hasMint
            ? {
                mint: async () => {
                  events.push(["mint"]);
                  if (request.mintError) throw new Error(request.mintError);
                  return request.mintToken;
                },
              }
            : {}),
        }
      : undefined;
  const contextValues = new Map([
    [KEYS.target, createTarget(request.target ?? DEFAULT_TARGET)],
  ]);
  if (request.injectorMode === "direct") {
    contextValues.set(KEYS.injector, (...args) => {
      events.push(["inject", ...args]);
      if (request.injectorError) throw new Error(request.injectorError);
    });
  }
  if (request.injectorMode === "resolver_none") {
    contextValues.set(KEYS.resolver, () => {
      events.push(["resolver"]);
      return undefined;
    });
  }
  contextValues.set(KEYS.kind, request.patKind);
  const requestContext = {
    get(key) {
      events.push(["context.get", key]);
      return contextValues.get(key);
    },
    set(key, value) {
      contextValues.set(key, value);
    },
  };
  const github = {
    integrationStorage: {
      settings: {
        async get(orgId, userId) {
          events.push(["settings.get", orgId, userId]);
          if (provider.settingsError) throw new Error(provider.settingsError);
          return provider.settings;
        },
      },
    },
    versionControl: {
      async getRepositoryAccess({ orgId, repositoryId }) {
        events.push(["repository.access", orgId, repositoryId]);
        if (provider.repositoryError) throw new Error(provider.repositoryError);
        const repositoryAccess = Object.hasOwn(provider, "repositoryAccess")
          ? provider.repositoryAccess
          : {
              authorization:
                provider.repositoryToken === null ||
                provider.repositoryToken === undefined
                  ? undefined
                  : { token: provider.repositoryToken },
            };
        return repositoryAccess;
      },
    },
  };
  const tool = createGithubSubscriptionTools(requestContext, github).github_refresh_token;
  events.length = 0;
  contextValues.set(KEYS.target, createTarget(request.target));
  let result;
  try {
    result = { status: "ok", toolResult: await tool.execute({}) };
  } catch (error) {
    result = {
      status: "error",
      message: error instanceof Error ? error.message : String(error),
    };
  }
  return JSON.stringify({
    scenario,
    given,
    when: { operation: tool.id },
    then: { events, result },
  });
};

const rows = [];
for (const scenario of scenarios) {
  rows.push(await capture(scenario));
}
process.stdout.write(`${rows.join("\n")}\n`);
