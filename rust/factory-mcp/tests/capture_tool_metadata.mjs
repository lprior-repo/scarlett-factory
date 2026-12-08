import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? resolve(import.meta.dirname, "../../../node_modules/@mastra/factory/dist");
const load = (path) => import(pathToFileURL(resolve(factoryDist, path)).href);
const [{ createFactoryMcpTools }, { FACTORY_TOOL_ANNOTATIONS }] = await Promise.all([
  load("mcp/routes.js"),
  load("tools/annotations.js"),
]);

let inert;
inert = new Proxy(() => inert, {
  apply: () => inert,
  construct: () => inert,
  get: () => inert,
});
const fakeTools = new Proxy({}, { get: () => inert });
const scope = {
  orgId: "fixture-org",
  factoryProjectId: "fixture-project",
  userId: "fixture-user",
  sessionId: "fixture-session",
  resourceId: "fixture-user",
  threadId: "fixture-session",
  kind: "user",
  interactive: true,
};
const deps = {
  publicOrigin: "https://factory.example.test",
  tools: fakeTools,
};

function exposure(options) {
  const tools = options === undefined
    ? createFactoryMcpTools(scope, deps)
    : createFactoryMcpTools(scope, deps, options);
  return Object.entries(tools).map(([name, tool]) => ({
    name,
    annotations: tool.mcp?.annotations ?? null,
  }));
}

const capture = {
  annotations: Object.entries(FACTORY_TOOL_ANNOTATIONS).map(([name, annotations]) => ({
    name,
    annotations,
  })),
  exposure: {
    unspecified: exposure(undefined),
    persistedTrue: exposure({ persistedSession: true }),
    persistedFalse: exposure({ persistedSession: false }),
    persistedNull: exposure({ persistedSession: null }),
  },
};

process.stdout.write(`${JSON.stringify(capture, null, 2)}\n`);
