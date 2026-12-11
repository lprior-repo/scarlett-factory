// Classic script run once per plugin evaluation. Transcribes `loadPluginRecord` from
// `@mastra/code-sdk/dist/plugins/loader.js` from `importPluginModule` onward. Native code resolves
// the entry path, checks it is a readable `.ts` file, and lists the asset directories first, then
// calls `__scarlettLoadPlugin` with those results; `import()` runs the module through the native
// module loader.

// ES modules have no CommonJS scope. QuickJS reports these names as undeclared, so map its text
// to the wording Node's ESM loader uses. `typeof` on them stays "undefined", as in Node.
const esmScopeMessages = {
	__dirname: "__dirname is not defined in ES module scope",
	__filename: "__filename is not defined in ES module scope",
	require: "require is not defined in ES module scope, you can use import instead",
};

function loadErrorMessage(error) {
	if (!(error instanceof Error)) return String(error);
	for (const [name, message] of Object.entries(esmScopeMessages)) {
		if (error.message === `${name} is not defined`) return message;
	}
	return error.message;
}

function validatePluginExport(value) {
	if (!value || typeof value !== "object") throw new Error('Plugin module must export a plugin object as default or named "plugin" export');
	const plugin = value;
	if (typeof plugin.id !== "string" || plugin.id.trim().length === 0) throw new Error("Plugin id must be a non-empty string");
	if (plugin.tools !== undefined && typeof plugin.tools !== "object" && typeof plugin.tools !== "function") throw new Error("Plugin tools must be an object or function");
	if (plugin.processors !== undefined && typeof plugin.processors !== "object" && typeof plugin.processors !== "function") throw new Error("Plugin processors must be an array, object, or function");
	if (plugin.signalProviders !== undefined && !Array.isArray(plugin.signalProviders) && typeof plugin.signalProviders !== "function") throw new Error("Plugin signal providers must be an array or function");
	return plugin;
}

function validatePluginConfigSchema(schema) {
	if (!schema || typeof schema !== "object" || Array.isArray(schema)) return undefined;
	const validated = {};
	for (const [key, option] of Object.entries(schema)) {
		if (!option || typeof option !== "object" || Array.isArray(option)) continue;
		const record = option;
		if (record.type !== "model" && record.type !== "boolean" && record.type !== "string") continue;
		validated[key] = {
			type: record.type,
			...(typeof record.label === "string" ? { label: record.label } : {}),
			...(typeof record.description === "string" ? { description: record.description } : {}),
			...(typeof record.default === "string" || typeof record.default === "boolean" ? { default: record.default } : {}),
		};
	}
	return Object.keys(validated).length > 0 ? validated : undefined;
}

function resolvePluginConfigValues(schema, recordValues) {
	const values = {};
	if (!schema) return values;
	for (const [key, option] of Object.entries(schema)) {
		const value = recordValues?.[key];
		if (option.type === "boolean") {
			values[key] = typeof value === "boolean" ? value : typeof option.default === "boolean" ? option.default : false;
			continue;
		}
		values[key] = typeof value === "string" ? value : typeof option.default === "string" ? option.default : undefined;
	}
	return values;
}

async function resolvePluginTools(plugin, context) {
	if (!plugin.tools) return { tools: {}, renderConfigs: {} };
	const entries = typeof plugin.tools === "function" ? await plugin.tools(context) : plugin.tools;
	if (!entries || typeof entries !== "object" || Array.isArray(entries)) throw new Error("Plugin tools function must return an object");
	return normalizePluginToolEntries(entries);
}

function normalizePluginToolEntries(entries) {
	const tools = {};
	const renderConfigs = {};
	for (const [name, entry] of Object.entries(entries)) {
		if (!isToolEntryObject(entry)) throw new Error(`Plugin tool "${name}" must be an object with a tool property`);
		tools[name] = entry.tool;
		if (entry.render) renderConfigs[name] = entry.render;
	}
	return { tools, renderConfigs };
}

function isToolEntryObject(entry) {
	if (!entry || typeof entry !== "object" || !("tool" in entry)) return false;
	const tool = entry.tool;
	return !!tool && typeof tool === "object" && !Array.isArray(tool);
}

async function resolvePluginProcessors(plugin, context) {
	if (!plugin.processors) return { input: [], output: [] };
	const entries = typeof plugin.processors === "function" ? await plugin.processors(context) : plugin.processors;
	if (!entries || typeof entries !== "object") throw new Error("Plugin processors function must return an array or object");
	return normalizePluginProcessorEntries(entries);
}

function normalizePluginProcessorEntries(entries) {
	const input = Array.isArray(entries) ? entries : (entries.input ?? []);
	const output = Array.isArray(entries) ? [] : (entries.output ?? []);
	if (!Array.isArray(input) || !Array.isArray(output)) throw new Error("Plugin processor lanes must be arrays");
	for (const processor of [...input, ...output]) {
		if (!processor || typeof processor !== "object" || typeof processor.id !== "string") throw new Error("Plugin processors must be objects with an id");
	}
	return { input, output };
}

async function resolvePluginSignalProviders(plugin, context) {
	if (!plugin.signalProviders) return [];
	const entries = typeof plugin.signalProviders === "function" ? await plugin.signalProviders(context) : plugin.signalProviders;
	if (!Array.isArray(entries)) throw new Error("Plugin signal providers function must return an array");
	for (const [index, provider] of entries.entries()) {
		if (!isPluginSignalProvider(provider)) throw new Error(`Plugin signal provider at index ${index} must be a SignalProvider (an object with an id that implements connect, startPolling, stop and __registerMastra)`);
	}
	return entries;
}

// The SDK first checks `instanceof SignalProvider`, which only a copy of `@mastra/core` can
// satisfy. Every instance of that class has these members, so the structural check decides alone.
function isPluginSignalProvider(value) {
	if (!value || typeof value !== "object") return false;
	const candidate = value;
	return typeof candidate.id === "string" && candidate.id.length > 0 && typeof candidate.connect === "function" && typeof candidate.startPolling === "function" && typeof candidate.stop === "function" && typeof candidate.__registerMastra === "function";
}

async function resolvePluginInstructions(plugin, context) {
	if (plugin.instructions === undefined) return undefined;
	const instructions = typeof plugin.instructions === "function" ? await plugin.instructions(context) : plugin.instructions;
	if (typeof instructions !== "string") throw new Error("Plugin instructions must be a string");
	const trimmed = instructions.trim();
	return trimmed.length > 0 ? trimmed : undefined;
}

async function importActivePlugin(input) {
	const { record, entryPath } = input;
	const mod = await import(entryPath);
	const plugin = validatePluginExport(mod.default ?? mod.plugin);
	if (plugin.id !== record.id) throw new Error(`Plugin id mismatch: registry has "${record.id}" but module exports "${plugin.id}"`);
	const configSchema = validatePluginConfigSchema(plugin.config);
	const configValues = resolvePluginConfigValues(configSchema, record.config);
	const context = {
		cwd: input.projectRoot,
		scope: record.scope,
		pluginDir: input.pluginDir,
		config: configValues,
	};
	const { tools } = await resolvePluginTools(plugin, context);
	await resolvePluginProcessors(plugin, context);
	await resolvePluginSignalProviders(plugin, context);
	const instructions = await resolvePluginInstructions(plugin, context);
	return {
		status: "active",
		instructions: instructions ?? null,
		toolNames: Object.keys(tools).sort(),
		skillPaths: input.skillPaths,
		commandPaths: input.commandPaths,
	};
}

globalThis.__scarlettLoadPlugin = async function (inputJson) {
	try {
		return JSON.stringify(await importActivePlugin(JSON.parse(inputJson)));
	} catch (error) {
		return JSON.stringify({
			status: "load failed",
			error: loadErrorMessage(error),
		});
	}
};
