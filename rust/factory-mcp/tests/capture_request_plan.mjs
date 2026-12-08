import { registerHooks } from "node:module";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? resolve(import.meta.dirname, "../../../node_modules/@mastra/factory/dist");
const routeUrl = pathToFileURL(resolve(factoryDist, "mcp/routes.js")).href;
const replacements = new Map([
  ["@mastra/mcp", new URL("./capture_mcp_server.mjs", import.meta.url).href],
  ["../tools/index.js", new URL("./capture_factory_tools.mjs", import.meta.url).href],
  ["./events.js", new URL("./capture_activity_event.mjs", import.meta.url).href],
]);

registerHooks({
  resolve(specifier, context, nextResolve) {
    const replacement = context.parentURL === routeUrl ? replacements.get(specifier) : undefined;
    return replacement === undefined
      ? nextResolve(specifier, context)
      : { url: replacement, shortCircuit: true };
  },
});

const { buildFactoryMcpRoutes } = await import(routeUrl);
const projectRows = [
  { id: "project-newer", name: "Newer project", createdAtMs: 200 },
  { id: "project-older", name: null, createdAtMs: 100 },
];
const scenarios = [
  {
    name: "no_token",
    input: {
      authorization: null,
      tenant: null,
      organizationId: null,
      projects: projectRows,
      sessionExists: false,
    },
  },
  {
    name: "invalid_token",
    input: {
      authorization: "Bearer synthetic-invalid",
      tenant: null,
      organizationId: null,
      projects: projectRows,
      sessionExists: false,
    },
  },
  {
    name: "organization_required",
    input: {
      authorization: "Bearer synthetic-no-org",
      tenant: { userId: "user-no-org", orgId: null, profile: null },
      organizationId: null,
      projects: projectRows,
      sessionExists: false,
    },
  },
  {
    name: "organization_empty",
    input: {
      authorization: "Bearer synthetic-empty-org",
      tenant: { userId: "user-empty-org", orgId: "", profile: null },
      organizationId: "required-org",
      projects: projectRows,
      sessionExists: false,
    },
  },
  {
    name: "organization_forbidden",
    input: {
      authorization: "Bearer synthetic-wrong-org",
      tenant: { userId: "user-wrong-org", orgId: "other-org", profile: null },
      organizationId: "required-org",
      projects: projectRows,
      sessionExists: false,
    },
  },
  {
    name: "no_project",
    input: {
      authorization: "Bearer synthetic-no-project",
      tenant: { userId: "user-empty-project", orgId: "org-empty", profile: null },
      organizationId: null,
      projects: [],
      sessionExists: false,
    },
  },
  {
    name: "admitted_oldest_null_name_persisted",
    input: {
      authorization: "Bearer synthetic-admitted",
      tenant: {
        userId: "user-a",
        orgId: "org-a",
        profile: {
          id: "profile-id-not-used",
          name: "   ",
          email: "  dev@example.test ",
          avatarUrl: " https://avatar.example.test/u ",
          extra: "not-carried",
        },
      },
      organizationId: null,
      projects: projectRows,
      sessionExists: true,
    },
  },
  {
    name: "admitted_empty_name_unpersisted",
    input: {
      authorization: "Bearer synthetic-no-session",
      tenant: {
        userId: "user-b",
        orgId: "org-b",
        profile: {
          id: "profile-id-not-used",
          name: "  ",
          email: "  ",
          avatarUrl: " \t ",
          extra: "not-carried",
        },
      },
      organizationId: null,
      projects: [
        { id: "project-empty-name", name: "", createdAtMs: 100 },
        { id: "project-newer", name: "Newer project", createdAtMs: 200 },
      ],
      sessionExists: false,
    },
  },
];

let inert;
inert = new Proxy(() => inert, {
  apply: () => inert,
  construct: () => inert,
  get: () => inert,
});

function toolDependencies(scenario, capture) {
  const sessions = {
    getBySessionId: async (sessionId) => {
      capture.calls.push({ method: "sessions.getBySessionId", sessionId });
      return scenario.input.sessionExists;
    },
  };
  return new Proxy({ sessions }, {
    get: (target, property) => property in target ? target[property] : inert,
  });
}

function contextFor(authorization) {
  const headers = new Headers();
  if (authorization !== null) {
    headers.set("Authorization", authorization);
  }
  const raw = new Request("https://factory.example.test/mcp", { method: "POST", headers });
  return {
    req: {
      url: raw.url,
      raw,
      header: (name) => raw.headers.get(name),
    },
    json: (body, status = 200) => new Response(JSON.stringify(body), {
      status,
      headers: { "Content-Type": "application/json" },
    }),
  };
}

function dependencies(scenario, capture) {
  const projectRowsForRoute = scenario.input.projects.map((project) => ({
    id: project.id,
    name: project.name,
    createdAt: new Date(project.createdAtMs),
  }));
  return {
    verifyAccessToken: async (token) => {
      capture.calls.push({ method: "verifyAccessToken", token });
      return scenario.input.tenant;
    },
    publicOrigin: "https://factory.example.test",
    authorizationServers: ["https://login.example.test"],
    ...(scenario.input.organizationId === null
      ? {}
      : { organizationId: scenario.input.organizationId }),
    projects: {
      list: async ({ orgId }) => {
        capture.calls.push({ method: "projects.list", input: { orgId } });
        return projectRowsForRoute;
      },
    },
    sourceControls: [],
    tools: toolDependencies(scenario, capture),
  };
}

async function normalizeReply(response) {
  return {
    status: response.status,
    body: await response.json(),
    wwwAuthenticate: response.headers.get("www-authenticate"),
  };
}

async function captureScenario(scenario) {
  const capture = {
    calls: [],
    construction: [],
    scope: null,
    activity: null,
    plan: null,
    toolNames: [],
    eventNames: [],
    transportIntercepted: false,
  };
  globalThis.__factoryRequestPlanCapture = capture;
  const routes = buildFactoryMcpRoutes(dependencies(scenario, capture));
  const route = routes.find((candidate) => candidate.path === "/mcp" && candidate.method === "POST");
  if (!route?.handler) {
    throw new Error("POST /mcp handler was not registered");
  }
  let result;
  try {
    result = { reply: await normalizeReply(await route.handler(contextFor(scenario.input.authorization))) };
  } catch (error) {
    if (error?.name !== "RequestPlanCaptureStop") {
      throw error;
    }
    result = {
      plan: capture.plan,
      toolNames: capture.toolNames,
      eventNames: capture.eventNames,
      transportIntercepted: capture.transportIntercepted,
    };
  }
  return {
    name: scenario.name,
    input: scenario.input,
    calls: capture.calls,
    construction: capture.construction,
    result,
  };
}

const cases = [];
for (const scenario of scenarios) {
  cases.push(await captureScenario(scenario));
}
process.stdout.write(`${JSON.stringify({ cases }, null, 2)}\n`);
