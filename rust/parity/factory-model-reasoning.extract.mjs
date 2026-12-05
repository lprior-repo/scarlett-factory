#!/usr/bin/env node
// Reproduce compact catalog+reasoning data from the exact installed @mastra/core artifact.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [packageRoot, registryOutput, oracleOutput, allCasesOutput] = process.argv.slice(2);
if (!packageRoot || !registryOutput || !oracleOutput) {
  throw new Error('usage: factory-model-reasoning.extract.mjs <@mastra/core root> <registry.json> <oracle.json> [all-cases.json]');
}
const packageJson = JSON.parse(fs.readFileSync(path.join(packageRoot, 'package.json'), 'utf8'));
if (packageJson.name !== '@mastra/core' || packageJson.version !== '1.87.0-alpha.12') {
  throw new Error(`expected pinned @mastra/core@1.87.0-alpha.12; found ${packageJson.name}@${packageJson.version}`);
}
process.env.MASTRA_OFFLINE = 'true';
process.env.MASTRA_AUTO_REFRESH_PROVIDERS = 'false';
const api = await import(pathToFileURL(path.join(packageRoot, 'dist/llm/index.js')));
const modelLists = api.GatewayRegistry.getInstance().getModels();
const capabilities = path.join(packageRoot, 'dist', 'capabilities');
const providers = Object.create(null);
for (const file of fs.readdirSync(capabilities).sort()) {
  if (!file.endsWith('.json')) continue;
  const provider = decodeURIComponent(file.slice(0, -'.json'.length));
  const { reasoning } = JSON.parse(fs.readFileSync(path.join(capabilities, file), 'utf8'));
  // A listed model answers with [] only when its provider published reasoning data.
  if (reasoning && typeof reasoning === 'object' && !Array.isArray(reasoning)) {
    providers[provider] = { models: modelLists[provider] ?? [], reasoning };
  }
}
const artifact = { version: packageJson.version, providers };
fs.writeFileSync(registryOutput, `${JSON.stringify(artifact)}\n`);

const queries = [
  { id: 'known-controls-direct', model: 'openrouter/openai/gpt-5.6' },
  { id: 'known-no-controls', model: 'openrouter/anthropic/claude-sonnet-4-5' },
  { id: 'unknown-model', model: 'openrouter/no-such-model' },
  { id: 'unqualified-model', model: 'gpt-5.6' },
  { id: 'gateway-nested', model: 'aixy/openai/gpt-5.6-luna' },
  { id: 'budget-and-toggle', model: '302ai/qwen3.7-max' },
  { id: 'signed-token-budget', model: 'nvidia/nvidia/nemotron-3-ultra-550b-a55b' },
  { id: 'bedrock-provider-alias', model: 'amazon-bedrock/claude-sonnet-4-5' },
  { id: 'bedrock-region-and-vendor', model: 'amazon-bedrock/us.anthropic.claude-sonnet-4-5' },
  { id: 'bedrock-preserve-oss-vendor-segment', model: 'aws-bedrock/us.openai.gpt-oss-120b-1:0' },
  { id: 'missing-capability-is-not-empty', model: 'github-copilot/gpt-4o' },
];
const oracle = queries.map(({ id, model }) => ({
  id,
  model,
  options: api.getModelReasoningOptions(model) ?? null,
}));
fs.writeFileSync(oracleOutput, `${JSON.stringify({ version: packageJson.version, cases: oracle }, null, 2)}\n`);
if (allCasesOutput) {
  const models = new Set();
  for (const [provider, names] of Object.entries(modelLists)) {
    for (const model of names) models.add(`${provider}/${model}`);
  }
  for (const [provider, data] of Object.entries(providers)) {
    for (const model of Object.keys(data.reasoning)) models.add(`${provider}/${model}`);
  }
  const allCases = [...models].sort().map(model => [model, api.getModelReasoningOptions(model) ?? null]);
  fs.writeFileSync(allCasesOutput, `${JSON.stringify(allCases)}\n`);
}
