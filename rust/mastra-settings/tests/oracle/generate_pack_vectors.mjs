// Generates tests/fixtures/packs/vectors.json by running the real JS onboarding/packs.js.
// Usage: PATH=$HOME/.local/share/mise/installs/node/24.14.0/bin:$PATH node tests/oracle/generate_pack_vectors.mjs
// Override the JS source with SCARLETT_PACKS_JS=/path/to/onboarding/packs.js.
import { mkdirSync, writeFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

delete process.env.DEFAULT_OM_MODEL_ID;
delete process.env.GOOGLE_GENERATIVE_AI_API_KEY;

const here = dirname(fileURLToPath(import.meta.url));
const packsJs = process.env.SCARLETT_PACKS_JS ?? "/home/lewis/src/Scarlett/node_modules/@mastra/code-sdk/dist/onboarding/packs.js";
const P = await import(pathToFileURL(packsJs).href);
const outDir = join(here, "..", "fixtures", "packs");

// JSON args cannot carry functions or `undefined`: a `canUseProvider` table becomes a predicate,
// and a missing trailing argument stays missing so default parameters apply.
function invoke(fn, args) {
	if (fn === "resolveAutoOMModelId") {
		const [current, table] = args;
		return P.resolveAutoOMModelId(current ?? undefined, (p) => table[p] === true);
	}
	return P[fn](...args);
}

const cases = [];
function add(fn, args) {
	let expected;
	try {
		const value = invoke(fn, args);
		expected = { value: value === undefined ? null : JSON.parse(JSON.stringify(value)) };
	} catch (error) {
		expected = { throws: error.constructor.name };
	}
	cases.push({ fn, args, expected });
}

// getBuiltinModePack / listBuiltinModePacks
for (const id of ["anthropic", "openai", "github-copilot", "nope", "custom:x"]) add("getBuiltinModePack", [id]);
add("listBuiltinModePacks", []);

// isKnownModePackId
add("isKnownModePackId", ["anthropic", []]);
add("isKnownModePackId", ["custom:a", [{ name: "a" }]]);
add("isKnownModePackId", ["custom:a", []]);
add("isKnownModePackId", ["custom:b", [{ name: "a" }]]);
add("isKnownModePackId", ["custom:", [{ name: "" }]]);
add("isKnownModePackId", ["custom:a", [{ name: 5 }]]);
add("isKnownModePackId", ["x", [{ name: "x" }]]);

// pruneUnknownModePackFallbacks
add("pruneUnknownModePackFallbacks", [{ anthropic: "openai", openai: "gone", "custom:a": "github-copilot", gone: "openai" }, [{ name: "a" }]]);
add("pruneUnknownModePackFallbacks", [{ anthropic: "custom:b", "custom:b": "openai" }, [{ name: "b" }]]);
add("pruneUnknownModePackFallbacks", [{}, []]);

// pruneUnknownPackAccountPreferences
const prefs = {
	anthropic: { "anthropic/claude-fable-5": "a", "anthropic/claude-haiku-4-5": "b", "anthropic/bogus": "c" },
	openai: {},
	"custom:a": { m1: "1", m2: "2" },
	"custom:b": { m2: "2" },
	"custom:c": { x: "1" },
	missing: { a: 1 },
};
const saved = [
	{ name: "a", models: { build: "m1" } },
	{ name: "b", models: ["m2"] },
	{ name: "c", models: null },
];
add("pruneUnknownPackAccountPreferences", [prefs, saved, {}]);
add("pruneUnknownPackAccountPreferences", [prefs, saved, { anthropic: { fast: "anthropic/bogus" } }]);
add("pruneUnknownPackAccountPreferences", [prefs, [], {}]);

// resolveModePackFallbackChain
add("resolveModePackFallbackChain", [{ anthropic: "openai", openai: "github-copilot" }, "anthropic", []]);
add("resolveModePackFallbackChain", [{ anthropic: "openai", openai: "anthropic" }, "anthropic", []]);
add("resolveModePackFallbackChain", [{ anthropic: "anthropic" }, "anthropic", []]);
add("resolveModePackFallbackChain", [{ anthropic: "ghost" }, "anthropic", []]);
add("resolveModePackFallbackChain", [{ anthropic: "custom:a", "custom:a": "openai" }, "anthropic", [{ name: "a" }]]);
add("resolveModePackFallbackChain", [{ anthropic: "custom:a", "custom:a": "openai" }, "anthropic", []]);
add("resolveModePackFallbackChain", [{}, "openai", []]);

// getAvailableModePacks
add("getAvailableModePacks", [{ anthropic: "oauth", openai: "apikey" }, []]);
add("getAvailableModePacks", [{ anthropic: "apikey", openai: "oauth", "github-copilot": "" }, []]);
add("getAvailableModePacks", [{ "github-copilot": "oauth" }, []]);
add("getAvailableModePacks", [{}, []]);
add("getAvailableModePacks", [{ anthropic: "apikey" }, [{ name: "mine", models: { build: "b", plan: "p", fast: "f", memory: "m" } }]]);
add("getAvailableModePacks", [{ openai: "apikey" }, [{ name: "partial", models: { build: "b" } }, { name: "empty", models: { memory: "" } }]]);
add("getAvailableModePacks", [{}, [{ name: "weird", models: { build: 5, plan: null, fast: { x: 1 } } }]]);
add("getAvailableModePacks", [{}, [{ name: "string models", models: "abc" }]]);
add("getAvailableModePacks", [{}, [{ models: { build: "x" } }]]);
add("getAvailableModePacks", [{}, [{ name: "nomodels" }]]);
add("getAvailableModePacks", [{}, [null]]);

// getAvailableOmPacks
add("getAvailableOmPacks", [{}]);
add("getAvailableOmPacks", [{ google: "oauth", anthropic: "apikey", openai: "oauth", deepseek: "apikey" }]);
add("getAvailableOmPacks", [{ google: "", anthropic: "oauth" }]);

// resolveProviderOMDefault
for (const p of ["google", "anthropic", "openai", "openai-codex", "deepseek", "github-copilot"]) add("resolveProviderOMDefault", [p]);
add("resolveProviderOMDefault", ["github-copilot", "custom/model"]);
add("resolveProviderOMDefault", ["github-copilot", ""]);
add("resolveProviderOMDefault", ["openai-codex", "custom/model"]);

// toMemoryModelId
add("toMemoryModelId", ["mastracode/anthropic/claude-fable-5"]);
add("toMemoryModelId", ["openai/gpt-x"]);
add("toMemoryModelId", ["mastracode/"]);
add("toMemoryModelId", ["mastra/anthropic/x"]);

// resolveAutoOMModelId
add("resolveAutoOMModelId", [null, {}]);
add("resolveAutoOMModelId", ["", { google: true }]);
add("resolveAutoOMModelId", ["anthropic/claude-fable-5", { google: true }]);
add("resolveAutoOMModelId", ["anthropic/claude-fable-5", {}]);
add("resolveAutoOMModelId", ["mastracode/anthropic/claude-fable-5", {}]);
add("resolveAutoOMModelId", ["openai/gpt-x", {}]);
add("resolveAutoOMModelId", ["openai-codex/gpt-x", {}]);
add("resolveAutoOMModelId", ["deepseek/v", {}]);
add("resolveAutoOMModelId", ["mistral/large", {}]);
add("resolveAutoOMModelId", ["mastra/anthropic/x", {}]);
add("resolveAutoOMModelId", ["mastra/mistral/x", {}]);
add("resolveAutoOMModelId", ["google/gemini-x", {}]);
add("resolveAutoOMModelId", ["google/gemini-x", { google: false }]);
add("resolveAutoOMModelId", ["/x", {}]);
add("resolveAutoOMModelId", ["mastracode/", {}]);
add("resolveAutoOMModelId", ["anthropic/", {}]);

// selectPreferredOMPack
add("selectPreferredOMPack", [{ anthropic: "apikey", openai: "oauth" }]);
add("selectPreferredOMPack", [{ anthropic: "apikey", openai: "apikey" }]);
add("selectPreferredOMPack", [{ anthropic: "apikey" }, "openai-codex"]);
add("selectPreferredOMPack", [{ openai: "oauth", anthropic: "oauth" }, "anthropic"]);
add("selectPreferredOMPack", [{}, "google"]);
add("selectPreferredOMPack", [{ google: "apikey", deepseek: "apikey" }, "deepseek"]);
add("selectPreferredOMPack", [{ google: "oauth" }, "github-copilot"]);
add("selectPreferredOMPack", [{}]);

mkdirSync(outDir, { recursive: true });
writeFileSync(join(outDir, "vectors.json"), `${JSON.stringify(cases, null, 1)}\n`);
console.log(`wrote ${cases.length} pack vectors`);
