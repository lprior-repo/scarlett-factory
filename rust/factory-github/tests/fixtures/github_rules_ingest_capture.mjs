// Drives the real GithubRules.ingest with stubbed collaborators (no network, no PG).
// Each scenario records every storage call and the commitRuleEvaluation request.
import { GithubRules } from "./dist/integrations/github/rules.capture.js";
import { writeFileSync } from "node:fs";

const FIXED_NOW = "2026-01-02T03:04:05.000Z";
const RealDate = Date;
globalThis.Date = class extends RealDate {
	constructor(...args) { if (args.length === 0) super(FIXED_NOW); else super(...args); }
	static now() { return new RealDate(FIXED_NOW).getTime(); }
};
const ORG = "org-1";
const PROJECT = "proj-1";
const REPO = { id: 42, full_name: "acme/widgets" };
const INSTALL = 7;

function issueCard(over = {}) {
	return {
		id: "wi-9",
		orgId: ORG,
		title: "Old title",
		parentWorkItemId: undefined,
		externalSource: { type: "issue", url: "https://github.com/acme/widgets/issues/9", externalId: "github-issue:9" },
		stages: [],
		workItem: { metadata: { githubRepositoryId: 42 } },
		metadata: {},
		acceptedAt: undefined,
		revision: 3,
		...over,
	};
}

function parsedIssueEdited({ title = "New title", body } = {}) {
	const changes = {};
	if (title !== undefined) changes.title = { from: "Old title" };
	if (body !== undefined) changes.body = { from: "x" };
	return {
		deliveryId: "delivery-1",
		event: "issues",
		payload: {
			action: "edited",
			installation: { id: INSTALL },
			repository: { id: REPO.id, full_name: REPO.full_name },
			sender: { login: "alice", type: "User" },
			issue: {
				number: 9,
				title,
				html_url: "https://github.com/acme/widgets/issues/9",
				state: "open",
				labels: [],
				assignees: [],
				user: { login: "alice" },
			},
			changes,
		},
	};
}

function makeDeps({ item, rules = {}, commitStatuses = ["committed"], freshItems = [] }) {
	const calls = [];
	const statuses = [...commitStatuses];
	const fresh = [...freshItems];
	const deps = {
		calls,
		projects: {
			get: async () => ({ createdAt: new Date("2026-01-01T00:00:00Z") }),
		},
		sourceControl: {
			projectRepositories: {
				listByExternalRepository: async () => [
					{ orgId: ORG, factoryProjectId: PROJECT, projectRepository: { id: "pr-1", inEnvironment: false } },
				],
			},
		},
		integrationStorage: {
			subscriptions: { listByTarget: async () => [] },
		},
		intake: undefined,
		configVersion: 1,
		github: {
			slug: "factory",
			identity: undefined,
			rules,
			getRepositoryCollaboratorPermission: async () => "read",
		},
		storage: {
			copyLegacyCards: async (input) => calls.push({ op: "copyLegacyCards", input }),
			listShared: async (input) => {
				calls.push({ op: "listShared", input });
				return item ? [item] : [];
			},
			getForProject: async () => undefined,
			get: async (input) => {
				calls.push({ op: "get", input });
				return fresh.length ? fresh.shift() : undefined;
			},
			update: async (input) => calls.push({ op: "update", input }),
			commitRuleEvaluation: async (request) => {
				calls.push({ op: "commitRuleEvaluation", request });
				return { status: statuses.length > 1 ? statuses.shift() : statuses[0] };
			},
		},
	};
	return deps;
}

async function run(name, { item, parsed, rules = {}, commitStatuses = ["committed"], freshItems = [], ruleName }) {
	rules = { ...rules, __name: ruleName };
	const deps = makeDeps({ item, rules, commitStatuses, freshItems });
	const rulesIngress = new GithubRules(deps);
	const result = await rulesIngress.ingest(parsed);
	const commitRequests = deps.calls.filter((c) => c.op === "commitRuleEvaluation").map((c) => c.request);
	const getCount = deps.calls.filter((c) => c.op === "get").length;
	return {
		scenario: name,
		input: { parsed, item: item ?? null, rule: rules.__name ?? null, commitStatuses, freshItems: freshItems ?? [], nowIso: FIXED_NOW },
		result,
		commitRequests,
		getCount,
	};
}

const scenarios = [];
scenarios.push(await run("linked-issue-edited-accepted", {
	item: issueCard(),
	parsed: parsedIssueEdited(),
}));
scenarios.push(await run("linked-issue-edited-rejected-by-rule", {
	item: issueCard(),
	parsed: parsedIssueEdited(),
	rules: {
		issueEdited: () => ({ type: "reject", code: "policy", reason: "No title edits." }),
	},
	ruleName: "reject-issue-edited",
}));
scenarios.push(await run("linked-issue-edited-duplicate-replayed", {
	item: issueCard(),
	parsed: parsedIssueEdited(),
	commitStatuses: ["replayed"],
}));
scenarios.push(await run("linked-issue-edited-stale-then-committed", {
	item: issueCard(),
	parsed: parsedIssueEdited(),
	commitStatuses: ["stale", "committed"],
	freshItems: [issueCard({ revision: 4 })],
}));
scenarios.push(await run("linked-issue-edited-card-missing-on-retry", {
	item: issueCard(),
	parsed: parsedIssueEdited(),
	commitStatuses: ["stale"],
	freshItems: [],
}));
scenarios.push(await run("unlinked-issue-edited-no-card", {
	item: undefined,
	parsed: parsedIssueEdited(),
}));

const out = scenarios.map((s) => JSON.stringify(s)).join("\n") + "\n";
const path = process.argv[2] ?? "/tmp/cap/github_ingest.jsonl";
writeFileSync(path, out);
console.log(`wrote ${scenarios.length} scenarios to ${path}`);
for (const s of scenarios) console.log(s.scenario, JSON.stringify(s.result), s.getCount, s.commitRequests.length);
