// Generates tests/fixtures/pack_activation/vectors.json by running the real JS onboarding/pack-activation.js.
// Usage: PATH=$HOME/.local/share/mise/installs/node/24.14.0/bin:$PATH node tests/oracle/generate_pack_activation_vectors.mjs
// Override the JS source with SCARLETT_PACK_ACTIVATION_JS=/path/to/onboarding/pack-activation.js.
import { mkdirSync, writeFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

delete process.env.DEFAULT_OM_MODEL_ID;
delete process.env.GOOGLE_GENERATIVE_AI_API_KEY;

const here = dirname(fileURLToPath(import.meta.url));
const activationJs = process.env.SCARLETT_PACK_ACTIVATION_JS ?? "/home/lewis/src/Scarlett/node_modules/@mastra/code-sdk/dist/onboarding/pack-activation.js";
const A = await import(pathToFileURL(activationJs).href);
const outDir = join(here, "..", "fixtures", "pack_activation");

const clone = (value) => structuredClone(value);
const base = () => ({
	models: {
		activeModelPackId: "anthropic",
		modeDefaults: {},
		subagentModels: {},
		modePackOverrides: {},
		packFallbacks: {},
		packAccountPreferences: {},
	},
	customModelPacks: [],
});

// Real builtin model ids are read from the JS module so account preferences key on them.
const P = await import(pathToFileURL(join(dirname(activationJs), "packs.js")).href);
const openaiBuild = P.getBuiltinModePack("openai").models.build;
const anthropicBuild = P.getBuiltinModePack("anthropic").models.build;

const rich = base();
rich.models.activeModelPackId = "custom:Kimi";
rich.models.modeDefaults = { build: "x" };
rich.models.subagentModels = { explore: "y" };
rich.models.modePackOverrides = { anthropic: { build: "anthropic/override", fast: "" }, openai: { plan: "openai/plan-override" } };
rich.models.packFallbacks = { anthropic: "openai", openai: "custom:Kimi", "custom:Kimi": "nope" };
rich.models.packAccountPreferences = { openai: { [openaiBuild]: "acct-1" }, "custom:Kimi": { "kimi/build": "acct-k" } };
rich.customModelPacks = [
	{ name: "Kimi", models: { build: "kimi/build", plan: "kimi/plan", fast: "kimi/fast", memory: "kimi/mem" } },
	{ name: "Thin", models: { build: "thin/build" } },
];

const duplicate = base();
duplicate.customModelPacks = [
	{ name: "Dup", models: { build: "dup/first", plan: "dup/first-plan" } },
	{ name: "Dup", models: { build: "dup/second" } },
];

const badEntry = base();
badEntry.customModelPacks = [null];

const settingsFixtures = { base: base(), rich, duplicate, badEntry };
const packIds = ["anthropic", "openai", "custom:Kimi", "custom:Thin", "custom:Dup", "custom:Missing", "nope"];
const modes = ["build", "plan", "fast", "memory", "nope"];

const cases = [];
function add(fn, settingsName, args, run) {
	let expected;
	try {
		const value = run();
		expected = { value: value === undefined ? null : JSON.parse(JSON.stringify(value)) };
	} catch (error) {
		expected = { throws: error.constructor.name };
	}
	cases.push({ fn, settings: settingsName, args, expected });
}

for (const [name, settings] of Object.entries(settingsFixtures)) {
	add("listResolvableModePacks", name, [], () => A.listResolvableModePacks(clone(settings)));
	add("listValidModePackIds", name, [], () => A.listValidModePackIds(clone(settings)));
	for (const raw of ["anthropic", "Kimi", " Kimi ", "custom:Kimi", "Dup", "Thin", "", "openai", "Missing", "nope"]) {
		add("resolveModePackArg", name, [raw], () => {
			const result = A.resolveModePackArg(clone(settings), raw);
			return "packId" in result ? { packId: result.packId } : { error: result.error };
		});
	}
	for (const packId of packIds) {
		for (const mode of modes) {
			add("resolvePackSelection", name, [packId, mode], () => A.resolvePackSelection(clone(settings), packId, mode));
		}
	}
	for (const packId of ["anthropic", "custom:Kimi", "custom:Thin", "custom:Dup", "custom:Missing"]) {
		add("activateModePackInSettings", name, [packId], () => {
			const mutated = clone(settings);
			A.activateModePackInSettings(mutated, packId);
			return mutated;
		});
	}
}

mkdirSync(outDir, { recursive: true });
writeFileSync(join(outDir, "vectors.json"), `${JSON.stringify({ settings: settingsFixtures, cases }, null, 1)}\n`);
console.log(`wrote ${cases.length} pack-activation vectors`);
