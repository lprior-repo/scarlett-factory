#!/usr/bin/env node
import fs from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [app, output] = process.argv.slice(2);
if (!app || !output) throw new Error('usage: factory-mastra-api-providers.extract.mjs APP OUTPUT');
process.env.MASTRA_OFFLINE = 'true';
process.env.MASTRA_AUTO_REFRESH_PROVIDERS = 'false';
const appRoot = path.resolve(app);
const { mastra } = await import(pathToFileURL(path.join(appRoot, 'src/mastra/index.ts')));
const serverDist = path.join(appRoot, 'node_modules/@mastra/deployer/node_modules/@mastra/server/dist');
const processorsRoute = await import(pathToFileURL(path.join(serverDist, 'server/handlers/processors.js')));
const toolProviderRoutes = await import(pathToFileURL(path.join(serverDist, 'server/handlers/tool-providers.js')));
const processorProviderRoutes = await import(pathToFileURL(path.join(serverDist, 'server/handlers/processor-providers.js')));
const vectorRoutes = await import(pathToFileURL(path.join(serverDist, 'vector-Bz-glead.js')));
const { RequestContext } = await import(pathToFileURL(path.join(appRoot, 'node_modules/@mastra/core/dist/request-context/index.js')));
const requestContext = new RequestContext();
const processors = await processorsRoute.LIST_PROCESSORS_ROUTE.handler({ mastra, requestContext });
const processorDetails = Object.fromEntries(await Promise.all(
  Object.keys(processors).map(async (processorId) => [
    processorId,
    await processorsRoute.GET_PROCESSOR_BY_ID_ROUTE.handler({ mastra, requestContext, processorId }),
  ]),
));
let toolProviders;
try {
  toolProviders = await toolProviderRoutes.LIST_TOOL_PROVIDERS_ROUTE.handler({ mastra });
} catch (error) {
  toolProviders = { error: error?.message ?? String(error) };
}
let processorProviders;
try {
  processorProviders = await processorProviderRoutes.LIST_PROCESSOR_PROVIDERS_ROUTE.handler({ mastra });
} catch (error) {
  processorProviders = { error: error?.message ?? String(error) };
}
const embedders = await vectorRoutes.i.handler({});
await fs.writeFile(output, `${JSON.stringify({ processors, processorDetails, toolProviders, processorProviders, embedders })}\n`);
