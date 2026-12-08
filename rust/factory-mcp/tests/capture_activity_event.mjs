import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules/@mastra/factory/dist";
const moduleUrl = pathToFileURL(resolve(factoryDist, "mcp/events.js")).href;
const { factoryActivityEvent: nativeFactoryActivityEvent } = await import(moduleUrl);

export function factoryActivityEvent(options) {
  const capture = globalThis.__factoryRequestPlanCapture;
  if (capture) {
    capture.activity = {
      orgId: options.orgId,
      factoryProjectId: options.factoryProjectId,
      viewer: options.viewer,
    };
    capture.construction.push("factoryActivityEvent");
  }
  return nativeFactoryActivityEvent(options);
}
