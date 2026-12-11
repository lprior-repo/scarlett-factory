// Shared harness for the dispatcher oracle and the route-effects scenarios.
// Loads the shipped @mastra/factory and @mastra/pg from LAB_DIR/node_modules and runs them against a
// real Postgres (DATABASE_URL). The dist's own migrations run through PgFactoryStorage.init(). Every
// call on a real storage domain goes through a recording proxy that appends one JSON-able entry to
// `recorder.calls`; collaborators the scenarios do not persist (audit, open runs, controller, board
// engine, intake routes) are recording doubles that throw, so the trace shows what is still unmodelled.
import { pathToFileURL } from "node:url";
import path from "node:path";

export const START_MS = Date.parse("2026-06-01T00:00:00.000Z");
export const ORG = "org-1";
export const USER = "user-1";

// The dist reads `new Date()` for every timestamp. Drive that from one controllable clock.
let nowMs = START_MS;
const RealDate = Date;
globalThis.Date = class FakeDate extends RealDate {
  constructor(...args) {
    if (args.length === 0) super(nowMs);
    else super(...args);
  }
  static now() {
    return nowMs;
  }
};

export const clock = {
  now: () => new RealDate(nowMs),
  advance(ms) {
    nowMs += ms;
  },
  reset() {
    nowMs = START_MS;
  },
};

export function plain(value) {
  if (value instanceof RealDate) return { $date: value.toISOString() };
  if (typeof value === "function") return "[fn]";
  if (typeof value === "bigint") return value.toString();
  if (Array.isArray(value)) return value.map(plain);
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, plain(v)]));
  }
  return value;
}

// Wraps `target` so each method call is recorded as {op, args, result|error}. Synchronous methods
// (subscriptions) keep their synchronous return value.
export function recording(calls, name, target) {
  return new Proxy(target, {
    get(t, prop) {
      const value = Reflect.get(t, prop, t);
      if (typeof value !== "function" || typeof prop !== "string") return value;
      return (...args) => {
        const op = `${name}.${prop}`;
        const entry = { op, args: plain(args) };
        let result;
        try {
          result = value.apply(t, args);
        } catch (error) {
          calls.push({ ...entry, error: error.message });
          throw error;
        }
        if (result && typeof result.then === "function") {
          return result.then(
            (resolved) => {
              calls.push({ ...entry, result: plain(resolved) });
              return resolved;
            },
            (error) => {
              calls.push({ ...entry, error: error.message });
              throw error;
            },
          );
        }
        calls.push({ ...entry, result: plain(result) });
        return result;
      };
    },
  });
}

// A collaborator the driver does not model: every call is recorded and throws.
export function unmodelled(calls, name) {
  return new Proxy(
    {},
    {
      get(_target, prop) {
        if (typeof prop !== "string" || prop === "then") return undefined;
        return (...args) => {
          calls.push({ op: `${name}.${prop}`, args: plain(args) });
          throw new Error(`driver: ${name}.${prop} is not modelled`);
        };
      },
    },
  );
}

export async function setup({ labDir, databaseUrl, warn = () => {}, domains = async () => ({}) }) {
  const root = path.resolve(labDir);
  const dist = (rel) => import(pathToFileURL(path.join(root, "node_modules/@mastra/factory/dist", rel)).href);
  const { PgFactoryStorage } = await import(pathToFileURL(path.join(root, "node_modules/@mastra/pg/dist/index.js")).href);
  const { WorkItemsStorage } = await dist("storage/domains/work-items/base.js");
  const { FactoryProjectsStorage } = await dist("storage/domains/projects/base.js");
  const { StoredBoardsStorage } = await dist("storage/domains/boards/base.js");
  const { ProjectBoardCache, occupiedPhasesOf } = await dist("boards/project-boards.js");
  const { createBoardRegistry } = await dist("boards/registry.js");

  const pg = new PgFactoryStorage({ connectionString: databaseUrl });
  const workItems = pg.registerDomain(new WorkItemsStorage());
  const factoryProjects = pg.registerDomain(new FactoryProjectsStorage());
  const storedBoards = pg.registerDomain(new StoredBoardsStorage());
  const extra = {};
  for (const [name, domain] of Object.entries(await domains(dist))) extra[name] = pg.registerDomain(domain);
  await pg.init();
  for (const name of pg.domainNames()) {
    const error = pg.domainInitError(name);
    if (error) throw error;
  }

  const calls = [];
  const registry = createBoardRegistry();
  const cache = new ProjectBoardCache({
    codeRegistry: registry,
    storage: recording(calls, "boards", storedBoards),
    projects: recording(calls, "projects", factoryProjects),
    occupiedPhases: occupiedPhasesOf(recording(calls, "work-items", workItems)),
    now: () => clock.now(),
    recheckMs: 0,
    warn: (message) => {
      calls.push({ op: "boards.warn", args: [message] });
      warn(message);
    },
  });

  const recorded = Object.fromEntries(Object.entries(extra).map(([name, domain]) => [name, recording(calls, name, domain)]));
  return {
    ...recorded,
    pg,
    storage: recording(calls, "work-items", workItems),
    factoryProjects: recording(calls, "projects", factoryProjects),
    storedBoards: recording(calls, "boards", storedBoards),
    registry,
    cache,
    recorder: {
      calls,
      drain(emit) {
        for (const call of calls.splice(0)) emit(call);
      },
    },
    unmodelled: (name) => unmodelled(calls, name),
    async close() {
      await pg.pool?.end?.();
    },
  };
}
