#!/usr/bin/env bash
set -euo pipefail
if [[ -z ${TARGET_REAPER_RUN_ROOT:-} ]]; then
  exec "${TARGET_REAPER_SCRATCH_LAUNCHER:-$HOME/.local/bin/target-reaper-scratch}" run -- /bin/bash "${BASH_SOURCE[0]}" "$@"
fi

source_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)
lab_node_modules=${LAB:-$source_dir/../..}
source_file=$lab_node_modules/node_modules/@mastra/core/dist/provider-registry-B9YvVrng.js
inputs=$source_dir/provider-capability-inputs.jsonl
[[ -r $source_file && -r $inputs ]] || { printf 'pinned capability source or fixture inputs are unavailable\n' >&2; exit 2; }

env -i "PATH=$PATH" node --input-type=module - "$source_file" "$inputs" <<'NODE'
import fs from 'node:fs';
import vm from 'node:vm';

const [sourcePath, inputPath] = process.argv.slice(2);
const source = fs.readFileSync(sourcePath, 'utf8');
const between = (start, end) => {
  const first = source.indexOf(start);
  const last = source.indexOf(end, first);
  if (first < 0 || last < 0) throw new Error(`pinned declaration not found: ${start}`);
  return source.slice(first, last);
};
const parseModelString = between('function parseModelString(modelString) {', '\n/**\n* Get provider configuration');
const overridesAndAliases = between('const capabilityOverrides = {', '\n/** Bedrock model-id region prefixes');
const bedrockConstants = between('/** Bedrock model-id region prefixes', '\nfunction isDirectory');
const decide = between('function getProviderCapabilitySupport(', '\nfunction loadReasoningByModel');
const sandbox = {
  cases: fs.readFileSync(inputPath, 'utf8').trim().split('\n').map((line) => JSON.parse(line)),
  active: null,
  loadProviderCapability(provider, dimension) {
    return sandbox.active.capabilityModels[provider]?.[dimension] ?? null;
  },
  GatewayRegistry: {
    getInstance() {
      return { getModels: () => sandbox.active.providerModels };
    }
  }
};
const executable = `${parseModelString}\n${overridesAndAliases}\n${bedrockConstants}\n${decide}\n` +
  '({ modelSupportsCapability });';
const { modelSupportsCapability } = vm.runInNewContext(executable, sandbox, { timeout: 1000 });
for (const fixture of sandbox.cases) {
  sandbox.active = fixture;
  const observed = modelSupportsCapability(fixture.model, fixture.capability);
  const answer = observed === undefined ? null : observed;
  if (answer !== fixture.answer) {
    throw new Error(`${fixture.name}: expected ${JSON.stringify(fixture.answer)}, pinned source returned ${JSON.stringify(answer)}`);
  }
  process.stdout.write(`${JSON.stringify({ ...fixture, answer, evidence: 'evaluated-pinned-private-function' })}\n`);
}
NODE
