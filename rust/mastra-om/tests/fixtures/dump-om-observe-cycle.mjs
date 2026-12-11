// Full observe cycle of the real @mastra/memory ObservationalMemory (dist src-CHDmfrJu.js) over the
// real @mastra/pg PostgresStore. Only the observer model is stubbed; storage, lock, CAS, index,
// thread patch and abort handling are the dist's own code running against PostgreSQL.
//
// Each scenario runs cycle 1 (commits "obs-1") and then cycle 2 under one variant:
//   committed     cycle 2 commits on top of cycle 1
//   aborted       the index callback aborts the signal: dist throws after indexing, before patchThread
//   head-moved    another writer commits to the head while the observer runs: dist recomposes
//   record-cleared the observer clears the observational memory record: dist reports not-committed
//
// Recorded per scenario: origin record, composed_from, cycle-2 messages, observer output, every
// storage/index/thread boundary call in order, the observe() result, and the rows left behind.
// Run through tests/fixtures/gen-om-observe-cycle.sh (private PostgreSQL inside bwrap --unshare-net).
//   OM_PG_ADMIN=postgres://... node dump-om-observe-cycle.mjs > om-observe-cycle-dist-vectors.json
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";
import { dirname, join } from "node:path";
import { createServer } from "node:http";

// Reproducible output: the dist draws ids from globalThis.crypto and stamps rows from Date. Both are
// pinned here, so every run yields byte-identical vectors. Each clock read advances one millisecond.
const RealDate = Date;
const PIN_T0 = RealDate.parse("2026-12-08T00:00:00.000Z");
let ticks = 0;
class PinnedDate extends RealDate {
	constructor(...args) {
		if (args.length === 0) super(PIN_T0 + ++ticks);
		else super(...args);
	}
	static now() {
		return PIN_T0 + ++ticks;
	}
}
globalThis.Date = PinnedDate;
let seq = 0;
const pinnedBytes = (n) => {
	const b = new Uint8Array(n);
	for (let i = 0; i < n; i++) b[i] = (seq++ * 131 + 7) & 255;
	return b;
};
Object.defineProperty(globalThis.crypto, "getRandomValues", {
	configurable: true,
	value: (arr) => {
		arr.set(pinnedBytes(arr.length));
		return arr;
	}
});
Object.defineProperty(globalThis.crypto, "randomUUID", {
	configurable: true,
	value: () => {
		const h = Buffer.from(pinnedBytes(16)).toString("hex");
		return `${h.slice(0, 8)}-${h.slice(8, 12)}-4${h.slice(13, 16)}-8${h.slice(17, 20)}-${h.slice(20, 32)}`;
	}
});
let mathSeq = 0;
Math.random = () => (((mathSeq++ * 7919 + 13) % 1000003) / 1000003);

const SCARLETT = "/home/lewis/src/Scarlett";
const requireScarlett = createRequire(`${SCARLETT}/package.json`);
const { PostgresStore } = await import(pathToFileURL(requireScarlett.resolve("@mastra/pg")).href);
const memoryDir = dirname(requireScarlett.resolve("@mastra/memory"));
const { p: ObservationalMemory } = await import(pathToFileURL(join(memoryDir, "src-CHDmfrJu.js")).href);
const pg = requireScarlett("pg");
const { createOpenAICompatible } = await import(pathToFileURL(requireScarlett.resolve("@ai-sdk/openai-compatible")).href);

const ADMIN = process.env.OM_PG_ADMIN;
if (!ADMIN) throw new Error("set OM_PG_ADMIN to the private PostgreSQL admin URL");

// Local OpenAI-compatible provider: records every request body the dist sends for the observer and
// answers with observer XML. Cycle 1 commits "obs-1"; cycle 2 commits "obs-2" (see the replies).
function startFakeProvider(onRequest) {
  const replies = [
    "<observations>obs-1</observations><current-task>task-1</current-task><suggested-response>continue-1</suggested-response>",
    "<observations>obs-2</observations><current-task>task-2</current-task><suggested-response>continue-2</suggested-response>",
  ];
  let n = 0;
  const srv = createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => (raw += c));
    req.on("end", () => {
      const body = JSON.parse(raw);
      const text = replies[Math.min(n, replies.length - 1)];
      n += 1;
      onRequest({ path: req.url, body });
      const id = `fake-${n}`;
      const usage = { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 };
      if (body.stream) {
        const chunk = (delta, finish_reason = null, extra = {}) =>
          `data: ${JSON.stringify({ id, object: "chat.completion.chunk", created: 1, model: body.model, choices: [{ index: 0, delta, finish_reason }], ...extra })}\n\n`;
        res.writeHead(200, { "content-type": "text/event-stream" });
        res.end(
          chunk({ role: "assistant", content: "" }) +
            chunk({ content: text }) +
            chunk({}, "stop") +
            `data: ${JSON.stringify({ id, object: "chat.completion.chunk", created: 1, model: body.model, choices: [], usage })}\n\n` +
            "data: [DONE]\n\n",
        );
        return;
      }
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({
        id, object: "chat.completion", created: 1, model: body.model,
        choices: [{ index: 0, message: { role: "assistant", content: text }, finish_reason: "stop" }],
        usage,
      }));
    });
  });
  return new Promise((resolve) =>
    srv.listen(0, "127.0.0.1", () => resolve({ srv, baseURL: `http://127.0.0.1:${srv.address().port}/v1` })),
  );
}
const THREAD = "thread-cycle";
const RESOURCE = "resource-cycle";
const T0 = Date.UTC(2026, 11, 1, 12, 0, 0);

function messages(prefix, startMs) {
  return ["a", "b"].map((suffix, i) => ({
    id: `${prefix}${suffix}`,
    role: i === 0 ? "user" : "assistant",
    threadId: THREAD,
    resourceId: RESOURCE,
    createdAt: new Date(startMs + i * 1000),
    content: { format: 2, parts: [{ type: "text", text: `${prefix}${suffix} text` }] },
  }));
}

function plain(value) {
  return JSON.parse(JSON.stringify(value, (_k, v) => (v === undefined ? "__undefined__" : v)));
}
function maskDbClock(row) {
  return Object.fromEntries(Object.entries(row).map(([k, v]) => [k, k.endsWith("Z") && v !== null ? "__db_now__" : v]));
}

async function withDatabase(name, body) {
  const admin = new pg.Client({ connectionString: ADMIN });
  await admin.connect();
  const db = `om_cycle_${name.replaceAll("-", "_")}`;
  await admin.query(`DROP DATABASE IF EXISTS "${db}" WITH (FORCE)`);
  await admin.query(`CREATE DATABASE "${db}"`);
  const url = ADMIN.replace(/\/[^/]*$/, `/${db}`);
  try {
    return await body(url);
  } finally {
    await admin.query(`DROP DATABASE IF EXISTS "${db}" WITH (FORCE)`);
    await admin.end();
  }
}

async function runScenario(name) {
  return withDatabase(name, async (url) => {
    const store = new PostgresStore({ id: `om-${name}`, connectionString: url });
    await store.init();
    const mem = await store.getStore("memory");
    const events = [];
    const origCommit = mem.commitActiveObservations.bind(mem);
    const origPatch = mem.patchThread.bind(mem);
    await mem.saveThread({
      thread: {
        id: THREAD,
        resourceId: RESOURCE,
        title: "cycle thread",
        metadata: {},
        createdAt: new Date(T0),
        updatedAt: new Date(T0),
      },
    });

    const ctrl = new AbortController();
    let cycle = 0;
    let scenarioStub = null;
    const { srv: providerSrv, baseURL } = await startFakeProvider((req) =>
      events.push({ kind: "provider-request", cycle, path: req.path, body: plain(req.body) }),
    );
    const observerModel = createOpenAICompatible({ name: "fake", baseURL, apiKey: "k" }).chatModel("observer-fake");
    const om = new ObservationalMemory({
      storage: mem,
      scope: "thread",
      retrieval: true,
      observation: { model: observerModel, messageTokens: 1000 },
      reflection: { model: "test/reflector" },
      onIndexObservations: async (args) => {
        events.push({ kind: "index", args: plain(args) });
        if (scenarioStub?.indexAbort) ctrl.abort("stop");
      },
    });
    mem.commitActiveObservations = async (input) => {
      events.push({ kind: "commit", cycle, input: plain(input) });
      const result = await origCommit(input);
      events.push({ kind: "commit-result", cycle, result: plain(result) });
      return result;
    };
    mem.patchThread = async (input) => {
      events.push({ kind: "patch-thread", cycle, input: plain(input) });
      return origPatch(input);
    };

    // Cycle 1: commits the first observation group so cycle 2 composes against non-empty head text.
    cycle = 1;
    await om.observe({ threadId: THREAD, resourceId: RESOURCE, messages: messages("c1", T0), force: true });
    events.push({ kind: "cycle-1-done" });

    const origin = await mem.getObservationalMemory(THREAD, RESOURCE);
    const cycle2Messages = messages("c2", T0 + 60_000);
    cycle = 2;
    const other = {
      id: origin.id,
      observations: "other-writer",
      tokenCount: 7,
      lastObservedAt: new Date(T0 + 90_000),
      observedMessageIds: ["other-1"],
      expectedActiveObservations: origin.activeObservations,
    };
    if (name === "head-moved") {
      scenarioStub = {
        beforeReturn: async () => {
          events.push({ kind: "other-writer-commit", input: plain(other) });
          events.push({ kind: "other-writer-result", result: plain(await origCommitRaw(other)) });
        },
      };
    } else if (name === "record-cleared") {
      scenarioStub = {
        beforeReturn: async () => {
          events.push({ kind: "clear-record" });
          await mem.clearObservationalMemory(THREAD, RESOURCE);
        },
      };
    } else if (name === "aborted") {
      scenarioStub = { indexAbort: true };
    }
    async function origCommitRaw(input) {
      return origCommit(input);
    }

    let observeResult;
    let observeError;
    try {
      observeResult = await om.observe({
        threadId: THREAD,
        resourceId: RESOURCE,
        messages: cycle2Messages,
        force: true,
        abortSignal: ctrl.signal,
      });
    } catch (error) {
      observeError = { name: error?.name, message: String(error?.message ?? error), reason: plain(ctrl.signal.reason ?? null) };
    }

    const { rows: obsRows } = await (async () => {
      const c = new pg.Client({ connectionString: url });
      await c.connect();
      try {
        return await c.query("SELECT * FROM mastra_observational_memory ORDER BY id");
      } finally {
        await c.end();
      }
    })();
    const { rows: threadRows } = await (async () => {
      const c = new pg.Client({ connectionString: url });
      await c.connect();
      try {
        return await c.query("SELECT * FROM mastra_threads ORDER BY id");
      } finally {
        await c.end();
      }
    })();

    providerSrv.close();
    return plain({
      name,
      threadId: THREAD,
      resourceId: RESOURCE,
      origin,
      composedFrom: origin.activeObservations,
      messages: cycle2Messages,
      events,
      observeResult: observeResult ?? null,
      observeError: observeError ?? null,
      // `*Z` audit columns are TIMESTAMPTZ DEFAULT NOW(): the PostgreSQL server clock, which Node cannot pin.
      // They are masked so the vectors stay byte-identical across runs; every other column is kept verbatim.
      rowsAfter: { observational_memory: obsRows.map(maskDbClock), threads: threadRows.map(maskDbClock) },
    });
  });
}

const scenarios = [];
for (const name of ["committed", "aborted", "head-moved", "record-cleared"]) {
  scenarios.push(await runScenario(name));
}
process.stdout.write(JSON.stringify({ generator: "rust/mastra-om/tests/fixtures/dump-om-observe-cycle.mjs", scenarios }, null, 2) + "\n");
