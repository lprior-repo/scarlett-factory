#!/usr/bin/env node
import fs from 'node:fs/promises';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [app, output] = process.argv.slice(2);
if (!app || !output) throw new Error('usage: factory-mastra-registry.extract.mjs APP OUTPUT');
process.env.MASTRA_OFFLINE = 'true';
process.env.MASTRA_AUTO_REFRESH_PROVIDERS = 'false';
const appRoot = path.resolve(app);
const { mastra } = await import(pathToFileURL(path.join(appRoot, 'src/mastra/index.ts')));
if (!mastra || typeof mastra.listAgents !== 'function' || typeof mastra.listTools !== 'function') {
  throw new Error('Mastra instance did not expose registry accessors');
}
const serverDist = path.join(appRoot, 'node_modules/@mastra/deployer/node_modules/@mastra/server/dist');
const agentHandlers = await import(pathToFileURL(path.join(serverDist, 'agents-BahA1CGQ.js')));
const toolHandlers = await import(pathToFileURL(path.join(serverDist, 'tools-B7fo5-OU.js')));
const processorHandlers = await import(pathToFileURL(path.join(serverDist, 'server/handlers/processors.js')));
const toolProviderHandlers = await import(pathToFileURL(path.join(serverDist, 'server/handlers/tool-providers.js')));
const vectorHandlers = await import(pathToFileURL(path.join(serverDist, 'vector-Bz-glead.js')));
const contextModule = await import(pathToFileURL(path.join(appRoot, 'node_modules/@mastra/core/dist/request-context/index.js')));
const requestContext = new contextModule.RequestContext();
const maybe = async (run) => { try { return await run(); } catch { return undefined; } };
const agentRegistry = agentHandlers.K;
const agents = await agentRegistry.LIST_AGENTS_ROUTE.handler({ mastra, requestContext });
const partialAgents = await agentRegistry.LIST_AGENTS_ROUTE.handler({ mastra, requestContext, partial: 'true' });
const agentDetails = {};
const agentSkills = {};
const voiceConfigured = {};
const memoryResolution = {};
for (const [id, agent] of Object.entries(mastra.listAgents() ?? {})) {
  agentDetails[id] = await agentRegistry.GET_AGENT_BY_ID_ROUTE.handler({ mastra, agentId: id, requestContext });
  const skills = await maybe(() => agentHandlers.$(agent, requestContext)) ?? [];
  agentSkills[id] = Object.fromEntries(await Promise.all(skills.map(async (skill) => {
    const full = await maybe(() => agent.getSkill(skill.name, { requestContext }));
    if (!full) return [skill.name, undefined];
    return [skill.name, Object.fromEntries(
      ['name', 'description', 'license', 'compatibility', 'metadata', 'path', 'instructions', 'source', 'references', 'scripts', 'assets']
        .map((field) => [field, full[field]])
        .filter(([, value]) => value !== undefined),
    )];
  })));
  voiceConfigured[id] = Boolean(await maybe(() => agent.getVoice({ requestContext })));
  // The schedule worker calls getMemory() with no arguments before a threaded run
  // (worker-3v9MNKg9.js:283): 'none' when unconfigured, 'threw' when resolution fails.
  memoryResolution[id] = await agent.getMemory().then((memory) => (memory ? 'resolved' : 'none'), () => 'threw');
}
const tools = await toolHandlers.a.handler({ mastra });
const toolDetails = Object.fromEntries(await Promise.all(Object.values(tools).map(async (tool) => [
  tool.id,
  await toolHandlers.i.handler({ mastra, toolId: tool.id }),
])));
const providers = await agentHandlers.q(mastra);
const processors = await processorHandlers.LIST_PROCESSORS_ROUTE.handler({ mastra, requestContext });
let toolProviders;
try {
  toolProviders = await toolProviderHandlers.LIST_TOOL_PROVIDERS_ROUTE.handler({ mastra });
} catch (error) {
  toolProviders = { error: error?.message ?? String(error) };
}
const embedders = await vectorHandlers.i.handler({});
const artifact = {
  agents, partialAgents, agentDetails, agentSkills, voiceConfigured, memoryResolution,
  tools, toolDetails, providers, processors, toolProviders, embedders,
};
await fs.writeFile(output, `${JSON.stringify(artifact)}\n`);
await mastra.getStorage?.()?.close?.();
console.log(`registry: ${Object.keys(agents).length} agents, ${Object.keys(tools).length} tools`);
