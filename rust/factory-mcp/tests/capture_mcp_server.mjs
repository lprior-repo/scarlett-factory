import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules/@mastra/factory/dist";
const moduleUrl = pathToFileURL(resolve(factoryDist, "../../mcp/dist/index.js")).href;
const { MCPServer: NativeMCPServer } = await import(moduleUrl);

export class MCPServer extends NativeMCPServer {
  constructor(config) {
    const capture = globalThis.__factoryRequestPlanCapture;
    if (capture) {
      const toolNames = Object.keys(config.tools);
      const eventNames = Object.keys(config.events);
      capture.activity = {
        eventName: eventNames[0],
        ...capture.activity,
      };
      capture.plan = {
        scope: capture.scope,
        persistedSession: toolNames.includes("factory_start_session"),
        server: {
          id: config.id,
          name: config.name,
          version: config.version,
          description: config.description,
          instructions: config.instructions,
          legacy: config.legacy,
        },
        activity: capture.activity,
      };
      capture.toolNames = toolNames;
      capture.eventNames = eventNames;
      capture.construction.push("MCPServer");
    }
    super(config);
  }

  startHTTP() {
    const capture = globalThis.__factoryRequestPlanCapture;
    if (capture) {
      capture.transportIntercepted = true;
    }
    const error = new Error("request plan captured before transport");
    error.name = "RequestPlanCaptureStop";
    throw error;
  }
}
