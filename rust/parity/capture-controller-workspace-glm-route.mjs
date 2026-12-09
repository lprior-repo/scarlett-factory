// Drives the pinned server route in-process, through `invokeRoute`, against synthetic
// controllers registered on a real Mastra. Each stand-in borrows the pinned AgentController's own
// `hasWorkspace` and `isWorkspaceReady`; only `init` and the registration hook are supplied.
// Nothing here starts a server or touches storage.
const { pathToFileURL } = await import("node:url");
const app = process.argv[2];
const at = (relative) => import(pathToFileURL(`${app}/node_modules/@mastra/${relative}`).href);
const server = await at("deployer/node_modules/@mastra/server/dist/server/server-adapter/index.js");
const { h: route } = await at(
  "deployer/node_modules/@mastra/server/dist/agent-controller-iTmSe1qY.js",
);
const { t: AgentController } = await at("core/dist/agent-controller-uT4kW9LT.js");
const { Mastra } = await at("core/dist/index.js");
const { RequestContext } = await at("core/dist/request-context/index.js");

const prototype = {
  hasWorkspace: AgentController.prototype.hasWorkspace,
  isWorkspaceReady: AgentController.prototype.isWorkspaceReady,
  __registerMastra() {},
  getChannels() {},
};
const controller = (workspace, init) => ({ ...prototype, id: "code", workspace, init });

const rows = [];
async function run(name, controllers, controllerId) {
  const mastra = new Mastra({ agentControllers: controllers });
  const requestContext = new RequestContext();
  const out = await server.invokeRoute(route, { mastra, requestContext, pathParams: { controllerId } });
  rows.push({ name, controllerId, ...out });
}
const init = async () => {};
const factory = () => "workspace";

await run("factory_binding", { code: controller(factory, init) }, "code");
await run("unconfigured", { code: controller(undefined, init) }, "code");
await run("static_pending", { code: controller({ status: "pending" }, init) }, "code");
await run("static_ready", { code: controller({ status: "ready" }, init) }, "code");
await run("static_error", { code: controller({ status: "error" }, init) }, "code");
await run("static_initializing", { code: controller({ status: "initializing" }, init) }, "code");
await run("static_destroying", { code: controller({ status: "destroying" }, init) }, "code");
await run("static_destroyed", { code: controller({ status: "destroyed" }, init) }, "code");
await run("init_rejects", { code: controller(factory, async () => { throw new Error("storage down"); }) }, "code");
await run("init_rejects_plain", { code: controller(factory, async () => { throw "plain"; }) }, "code");
await run("init_rejects_with_status", { code: controller(factory, async () => { throw Object.assign(new Error("gone"), { status: 410 }); }) }, "code");
await run("missing_controller", { code: controller(factory, init) }, "missing");
await run("empty_controller_id", { code: controller(factory, init) }, "");
process.stdout.write(JSON.stringify({ rows }, null, 2));
