// MASTRA_LAB=$HOME/.cache/scarlett-VelvetIntegrate-lab node capture_board_workflow_acceptance.mjs
import { createRequire } from "node:module";
import { writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { tmpdir } from "node:os";

const LAB = process.env.MASTRA_LAB ?? `${process.env.HOME}/.cache/scarlett-VelvetIntegrate-lab`;
const OUT = process.argv[2] ?? join(dirname(fileURLToPath(import.meta.url)), "fixtures", "board_workflow_acceptance.json");
const req = createRequire(join(LAB, "node_modules", "@mastra", "factory", "package.json"));
const DIST = dirname(req.resolve("@mastra/factory/package.json")) + "/dist";

const { Mastra } = await import(pathToFileURL(req.resolve("@mastra/core")).href);
const { LibSQLStore } = await import(pathToFileURL(req.resolve("@mastra/libsql")).href);
const { WorkflowBoardEngine, createBoardRegistry } = await import(pathToFileURL(join(DIST, "index.js")).href);
const { FactoryTransitionService } = await import(pathToFileURL(join(DIST, "rules", "transition-service.js")).href);
const { compileBoardDefinition } = await import(pathToFileURL(join(DIST, "boards", "define-board.js")).href);

const ORG = "org-1";
const PROJ = "proj-1";
const BOARD = "acceptance-board";
const CARD = "card-1";
const ACTOR_ID = "alice";

class MemoryWorkItems {
	#items = new Map();
	#ingress = new Map();
	seed(orgId, item) {
		this.#items.set(`${orgId}\0${item.id}`, structuredClone(item));
	}
	async get({ orgId, id }) {
		return this.#items.get(`${orgId}\0${id}`) ?? null;
	}
	async getTransitionResultByIngress(orgId, proj, identity) {
		return this.#ingress.get(`${orgId}\0${proj}\0${identity}`) ?? null;
	}
	async listDeferredDecisions() {
		return [];
	}
	async commitTransition(input) {
		const ingressKey = `${input.orgId}\0${input.factoryProjectId}\0${input.ingress.identity}`;
		const prior = this.#ingress.get(ingressKey);
		if (prior) return { status: "replayed", item: this.#items.get(`${input.orgId}\0${input.workItemId}`) ?? null, result: prior };
		let item = this.#items.get(`${input.orgId}\0${input.workItemId}`) ?? null;
		let code = null;
		let reason = null;
		if (!item) {
			code = "invalid_transition";
			reason = "Work item not found.";
		} else if (item.revision !== input.expectedRevision) {
			code = "stale";
			reason = "The work item changed before this transition committed.";
		} else if (input.evaluation.outcome === "rejected") {
			code = input.evaluation.code;
			reason = input.evaluation.reason;
		} else {
			item = { ...item, stages: [input.destinationStage], revision: item.revision + 1, updatedAt: new Date() };
			this.#items.set(`${input.orgId}\0${item.id}`, item);
		}
		const accepted = code === null && input.evaluation.outcome === "accepted";
		const result = accepted
			? { status: "accepted", transitionId: input.ingress.transitionId, itemId: item.id, revision: item.revision, stage: input.destinationStage, decisions: input.evaluation.decisions ?? [] }
			: { status: "rejected", transitionId: input.ingress.transitionId, itemId: input.workItemId, code, reason };
		this.#ingress.set(ingressKey, result);
		return { status: "committed", item, result };
	}
}

function seededBoard() {
	return compileBoardDefinition({
		id: BOARD,
		name: "Acceptance board",
		initialPhase: "intake",
		sourceClosed: { completed: "done", canceled: "canceled" },
		phases: {
			intake: { name: "Intake", kind: "resting", nextPhases: ["planning"] },
			planning: {
				name: "Planning",
				kind: "working",
				runner: { skill: "factory-plan", context: "work" },
				nextPhases: ["execute"],
				exitTool: { id: "submit_plan", autoApprove: false }
			},
			execute: {
				name: "Execute",
				kind: "working",
				runner: { skill: "factory-execute", context: "work", goal: { objective: "Build the plan approved in Planning.", maxRuns: 20 } },
				nextPhases: ["done"]
			},
			done: { name: "Done", kind: "terminal", nextPhases: [] },
			canceled: { name: "Canceled", kind: "terminal", nextPhases: [] }
		}
	});
}

function seededCard() {
	const created = new Date("2026-01-01T00:00:00Z");
	return {
		id: CARD,
		orgId: ORG,
		factoryProjectId: PROJ,
		title: "Acceptance card",
		description: null,
		stages: ["intake"],
		stageHistory: [],
		sessions: [],
		revision: 0,
		board: BOARD,
		externalSource: { integrationId: "github", type: "issue", externalId: "1", url: "https://github.com/o/r/issues/1" },
		parentWorkItemId: null,
		metadata: null,
		triageType: null,
		autonomyArmedAt: null,
		acceptedAt: null,
		createdBy: ACTOR_ID,
		createdAt: created,
		updatedAt: created,
		workItem: {
			sources: [],
			id: CARD,
			orgId: ORG,
			factoryProjectId: PROJ,
			provider: "factory",
			externalId: "1",
			key: null,
			url: "https://github.com/o/r/issues/1",
			title: "Acceptance card",
			state: null,
			labels: [],
			author: null,
			parentWorkItemId: null,
			metadata: null,
			revision: 0,
			syncedAt: null,
			createdAt: created,
			updatedAt: created
		}
	};
}

const board = seededBoard();
const boards = createBoardRegistry({ boards: [board] });
const workItems = new MemoryWorkItems();
workItems.seed(ORG, seededCard());

const transitions = new FactoryTransitionService({
	boards,
	storage: workItems,
	runInFlight: () => false
});

const engineContext = {
	transitionService: transitions,
	workItems,
	boards,
	discoverPullRequests: async () => [],
	runs: { inFlight: async () => false, stop: async () => false, countActive: async () => 0 }
};

const dbUrl = `file:${join(tmpdir(), `scarlett-acceptance-${process.pid}.db`)}`;
const storage = new LibSQLStore({ id: "acceptance", url: dbUrl });

function makeEngineAndMastra() {
	const engine = new WorkflowBoardEngine(engineContext, { interruptWaitMs: 50 });
	const mastra = new Mastra({ storage, workflows: { "factory-board": engine.workflow } });
	return { engine, mastra };
}

let { engine, mastra } = makeEngineAndMastra();

const journal = { steps: [] };
const step = (name, data) => { journal.steps.push({ name, ...data }); };

async function move(stage, ingress) {
	const before = await workItems.get({ orgId: ORG, id: CARD });
	let result = null;
	let error = null;
	try {
		result = await engine.requestMove({
			orgId: ORG,
			factoryProjectId: PROJ,
			workItemId: CARD,
			board: BOARD,
			stage,
			expectedRevision: before?.revision ?? 0,
			actor: { type: "human", id: ACTOR_ID },
			ingress
		});
	} catch (caught) {
		error = caught instanceof Error ? caught.message : String(caught);
	}
	const after = await workItems.get({ orgId: ORG, id: CARD });
	step("move", { stage, ingress, result, error, revision: after?.revision ?? null, stages: after?.stages ?? null });
	return result;
}

async function describe(label) {
	const state = await engine.describe({ workItemId: CARD });
	step("describe", { label, state: state ?? null });
	return state;
}

async function runEnded(binding) {
	const result = await engine.runEnded(binding, engine);
	step("runEnded", { binding, result });
	return result;
}

async function runPaused(binding) {
	await engine.runPaused(binding);
	step("runPaused", { binding });
}

async function cardDeleted() {
	await engine.cardDeleted({ workItemId: CARD });
	step("cardDeleted", {});
}

await move("planning", { type: "human", identity: "alice:intake->planning:1" });
await describe("after-intake->planning");
await move("execute", { type: "human", identity: "alice:planning->execute:1" });
await describe("after-planning->execute");
await runEnded({ orgId: ORG, factoryProjectId: PROJ, workItemId: CARD, bindingId: "b-1", role: "work", runEnd: "run-1", runsAgain: false });
await describe("after-runEnded");
await move("done", { type: "human", identity: "alice:execute->done:1" });
await describe("after-execute->done");
await move("planning", { type: "human", identity: "alice:done->planning:1" });
await describe("after-done->planning");
({ engine, mastra } = makeEngineAndMastra());
step("restart", {});
await move("planning", { type: "human", identity: "alice:done->planning:2" });
await describe("after-restart-retry");
await runPaused({ orgId: ORG, factoryProjectId: PROJ, workItemId: CARD, role: "work" });
await describe("after-runPaused");
await cardDeleted();
await describe("after-cardDeleted");

const boardFacts = {
	id: board.id,
	name: board.name,
	initialPhase: board.initialPhase,
	sourceClosed: board.sourceClosed ?? null,
	phases: board.phases,
	transitions: board.transitions
};
const seededItem = seededCard();

const fixture = {
	capturedWith: {
		node: process.version,
		source: "dist/board-engine/workflow-engine.js + rules/transition-service.js + Mastra/LibSQLStore",
		proxy: "none",
		dbUrl
	},
	boardFacts,
	seededItem,
	journal
};

await writeFile(OUT, JSON.stringify(fixture, null, 2));
console.log(`wrote ${OUT} (${journal.steps.length} steps)`);