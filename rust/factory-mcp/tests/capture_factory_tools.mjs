import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST ?? "/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules/@mastra/factory/dist";
const moduleUrl = pathToFileURL(resolve(factoryDist, "tools/index.js")).href;
const { createFactoryTools: nativeCreateFactoryTools } = await import(moduleUrl);

export function createFactoryTools(options) {
  const capture = globalThis.__factoryRequestPlanCapture;
  if (capture) {
    capture.scope = options.scope;
    capture.construction.push("createFactoryTools");
  }
  return nativeCreateFactoryTools(options);
}
