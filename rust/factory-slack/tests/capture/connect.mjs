// Captures createSlackConnectRoutes from the original @mastra/factory package.
// Usage: node connect.mjs <lab>/@mastra/factory/dist/integrations/slack/connect-route.js < connect.inputs.jsonl > ../fixtures/slack_connect.jsonl
// Each input step runs the registered route handler with `Date.now` pinned to
// the step's `nowMs` (default NOW_MS) and `fetch` replaced by the step's mock.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const { createSlackConnectRoutes } = await import(pathToFileURL(process.argv[2]).href);
const NOW_MS = 1_800_000_000_000;
const realNow = Date.now;
const realFetch = globalThis.fetch;
const realTimeout = AbortSignal.timeout;

const redirect = (url) => ({ redirect: url });
const json = (body, status = 200) => ({ body, status });

function contextFor(step) {
	return {
		req: {
			query: (key) => step.query?.[key],
			json: () => (step.body == null || step.body === "invalid" ? Promise.reject(new SyntaxError("no body")) : Promise.resolve(step.body)),
		},
		redirect,
		json,
	};
}

let tokenTimeoutMs;

function fetchFor(step, calls) {
	return async (url, init) => {
		calls.push({ url, body: Object.fromEntries(init.body), timeoutMs: tokenTimeoutMs });
		if (step.fetch === "throw") throw new TypeError("fetch failed");
		if (step.fetch === "timeout") throw new DOMException("The operation was aborted due to timeout", "TimeoutError");
		const fetched = step.fetch ?? { ok: true };
		return {
			ok: fetched.ok,
			json: () => (fetched.body == null ? Promise.reject(new SyntaxError("no json")) : Promise.resolve(fetched.body)),
		};
	};
}

let currentInput;
let currentStep;

function deps(input, saves, defaults, fetches) {
	const accounts = (input.accounts ?? []).map((a) => ({ ...a, linkedAt: new Date(a.linkedAt) }));
	return {
		auth: { ensureUser: async () => {}, tenant: () => input.tenant ?? null },
		tenantStateSigner: {
			sign: (orgId, userId, { factoryProjectId } = {}) => `signed:${orgId}:${userId}:${factoryProjectId ?? ""}`,
			verify: () => (currentStep.verify !== undefined ? currentStep.verify : currentInput.verify) ?? null,
		},
		oidc:
			input.oidc === null
				? undefined
				: { clientId: "cid", clientSecret: "sec", redirectBaseUrl: "https://app.test/", uiOrigin: "https://ui.test/" },
		accountLinks: {
			saveAccountLink: async (link) => {
				saves.push(link);
				return {
					platform: link.platform,
					externalTeamId: link.externalTeamId,
					externalUserId: link.externalUserId,
					externalTeamName: link.externalTeamName,
					externalUserName: link.externalUserName,
					defaultFactoryProjectId: input.link?.defaultFactoryProjectId ?? null,
					linkedAt: new Date(0),
				};
			},
			setDefaultFactory: async (update) => {
				defaults.push(update);
				return true;
			},
			listAccountLinksForUser: async () => accounts,
			deleteAccountLinkForUser: async (link) => {
				defaults.push({ delete: link });
				return input.deleted ?? true;
			},
		},
		projects: input.noProjects
			? undefined
			: {
					get: async ({ id }) => (input.projectsGetError ? Promise.reject(new Error("db down")) : (input.projectIds ?? []).includes(id)),
					list: async () => (input.projectsListError ? Promise.reject(new Error("db down")) : (input.factories ?? []).map((id) => ({ id }))),
				},
	};
}

function findRoute(routes, method, path) {
	const route = routes.find((r) => r.method === method && r.path === path);
	if (!route) throw new Error(`no route ${method} ${path}`);
	return route;
}

for (const line of readFileSync(0, "utf8").split("\n").filter(Boolean)) {
	const { name, input } = JSON.parse(line);
	const saves = [];
	const defaults = [];
	const fetches = [];
	currentInput = input;
	const routes = createSlackConnectRoutes(deps(input, saves, defaults, fetches));
	const results = [];
	try {
		for (const step of input.steps) {
			currentStep = step;
			const now = step.nowMs ?? NOW_MS;
			Date.now = () => now;
			globalThis.fetch = fetchFor(step, fetches);
			AbortSignal.timeout = (ms) => {
				tokenTimeoutMs = ms;
				return realTimeout.call(AbortSignal, ms);
			};
			const route = findRoute(routes, step.method ?? "GET", step.path);
			results.push(await route.handler(contextFor(step)));
		}
	} finally {
		Date.now = realNow;
		globalThis.fetch = realFetch;
		AbortSignal.timeout = realTimeout;
	}
	console.log(JSON.stringify({ name, input, expected: { results, saves, defaults, fetches } }));
}
