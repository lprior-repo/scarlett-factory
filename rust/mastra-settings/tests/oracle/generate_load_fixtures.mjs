// Generates tests/fixtures/load/<case>/ by running the real JS loadSettings.
// Usage: node tests/oracle/generate_load_fixtures.mjs
// Override the JS source with SCARLETT_SETTINGS_JS=/path/to/onboarding/settings.js.
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync, rmSync, existsSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { tmpdir } from "node:os";

const here = dirname(fileURLToPath(import.meta.url));
const settingsJs = process.env.SCARLETT_SETTINGS_JS ?? "/home/lewis/src/Scarlett/node_modules/@mastra/code-sdk/dist/onboarding/settings.js";
const { loadSettings } = await import(pathToFileURL(settingsJs).href);
const outRoot = join(here, "..", "fixtures", "load");

const CASES = {
	missing: {},
	empty_object: { settings: {} },
	null_root: { settings: "null" },
	array_root: { settings: "[1,2]" },
	invalid_json: { settings: "{" },
	preview_present: { settings: { preferences: { previewLines: 7, webSearchProvider: "bogus" } } },
	om_model_id: { settings: { models: { omModelId: "openai/x", modeDefaults: { plan: "a" } } } },
	varied_active_empty: { settings: { models: { activeModelPackId: "varied", modeDefaults: {} }, onboarding: { modePackId: "varied" }, customModelPacks: [] } },
	varied_existing_stale: { settings: { models: { activeModelPackId: "varied" }, customModelPacks: [{ name: "varied", models: { plan: "x" }, createdAt: "2020-01-01T00:00:00.000Z" }] } },
	varied_null_pack: { settings: { models: { activeModelPackId: "varied" }, customModelPacks: [null] } },
	varied_onboarding_only: { settings: { onboarding: { modePackId: "varied" }, models: { modeDefaults: { plan: "keep" } } } },
	experimental_invalid: { settings: { experimentalAgent: "bogus", preferences: { previewLines: 3 } } },
	experimental_durable: { settings: { experimentalAgent: "durable", preferences: { previewLines: 3 } } },
	lsp_invalid: { settings: { lsp: "bogus", preferences: { previewLines: 2 } } },
	signals_partial: { settings: { signals: { githubPollIntervalMs: 5000 }, preferences: { previewLines: 4 } } },
	auth_migrate: {
		settings: { models: { modeDefaults: { build: "kept" }, subagentModels: {} }, modelUseCounts: { m: 2 } },
		auth: { _modeModelId_plan: "p/one", _modeModelId_build: "ignored", _subagentModelId: "sa/default", _subagentModelId_explore: "sa/explore", _modelRanks: { "p/one": 3, m: 9 }, other: "keep" },
	},
	auth_no_settings: { auth: { _modeModelId_plan: "p/one" } },
	auth_null: { auth: "null" },
	auth_array: { auth: "[1]" },
	auth_invalid: { auth: "{" },
	auth_no_model_keys: { auth: { other: 1 } },
	auth_null_mode_defaults: { settings: { models: { modeDefaults: null } }, auth: { _modeModelId_plan: "x" } },
	auth_prefilled: { settings: { models: { modeDefaults: { plan: "set" } } }, auth: { _modeModelId_plan: "x", _modeModelId_build: "y" } },
};

// Same normalisation as the Rust test: migration timestamps differ per run.
const normalize = (text) => text.replace(/"createdAt": "[^"]*"/g, '"createdAt": "<ts>"');
const asText = (v) => (typeof v === "string" ? v : JSON.stringify(v, null, 2));
const readOrNull = (p) => (existsSync(p) ? normalize(readFileSync(p, "utf-8")) : null);

for (const [name, c] of Object.entries(CASES)) {
	const appDir = mkdtempSync(join(tmpdir(), "settings-oracle-"));
	process.env.MASTRA_APP_DATA_DIR = appDir;
	const inputDir = join(outRoot, name, "input");
	rmSync(join(outRoot, name), { recursive: true, force: true });
	mkdirSync(inputDir, { recursive: true });
	for (const [file, body] of [["settings.json", c.settings], ["auth.json", c.auth]]) {
		if (body === undefined) continue;
		writeFileSync(join(inputDir, file), asText(body));
		writeFileSync(join(appDir, file), asText(body));
	}
	let expected;
	try {
		const s = loadSettings(join(appDir, "settings.json"));
		const { _experimentalAgentSettingsPath: path, ...doc } = s;
		expected = { throws: false, result: JSON.parse(JSON.stringify(doc)), experimentalAgentSettingsPath: path ? path.replace(appDir, "<app>") : null };
	} catch {
		expected = { throws: true };
	}
	expected.files = { "settings.json": readOrNull(join(appDir, "settings.json")), "auth.json": readOrNull(join(appDir, "auth.json")) };
	writeFileSync(join(outRoot, name, "expected.json"), JSON.stringify(expected, null, 2) + "\n");
	rmSync(appDir, { recursive: true, force: true });
	console.log(`${name}: ${expected.throws ? "throws" : "ok"}`);
}
