import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

if (process.versions.node !== "24.14.0") throw new Error(`Expected Node 24.14.0, got ${process.versions.node}`);

const dist = process.env.FACTORY_DIST ?? resolve(import.meta.dirname, "../../../node_modules/@mastra/factory/dist");
const routes = await import(pathToFileURL(resolve(dist, "mcp/routes.js")));
const { createFactoryMcpTools } = routes;
const publicOrigin = "https://factory.example";
const scope = {
  orgId: "org /α",
  factoryProjectId: "factory/project?x=# 雪",
  userId: "user-search-fetch",
  sessionId: "session-search-fetch",
  resourceId: "resource-search-fetch",
  threadId: "thread-search-fetch",
  interactive: false
};
const query = "needle";
function searchItem(id, title) {
  return {
    id,
    title,
    externalSource: null,
    workItem: { provider: "factory", metadata: {}, sources: [] },
    metadata: {},
    stageHistory: [],
    sessions: {}
  };
}
const searchItems = [
  searchItem("skip/0", "not a hit"),
  ...Array.from({ length: 21 }, (_, index) =>
    searchItem(
      index === 0 ? "work item/α?x=#%" : `work-${index}`,
      index === 0 ? "Needle 0 🦊" : `Needle ${index}`
    )
  )
];
const nestedEntries = [
  ["tail", "last"],
  ["10", "ten"],
  ["2", "two"],
  ["1", "one"],
  ["accent", "naïve 雪 🦊"]
];
const detailsEntries = [
  ["label", "Résumé 雪 🦊"],
  ["10", "ten"],
  ["2", "two"],
  ["1", "one"],
  ["item", { title: null, description: "nullish title" }],
  ["nested", Object.fromEntries(nestedEntries)],
  ["array", ["one", { value: "two 🦊" }]]
];
const details = Object.fromEntries(detailsEntries);
const emptyTitleDetails = { item: { title: "" }, note: "empty title" };
const missingTitleDetails = { item: { description: "missing title" }, note: "no title" };
const fetchId = "card /β?x=#%";
const fetchContext = { marker: "context-λ", requestContext: {}, observe: {} };
const listErrorMessage = "listShared failed 🧪";
const inspectErrorMessage = "inspect failed 🧪";

function unexpected(path) {
  return new Proxy(function () {
    throw new Error(`Unexpected dependency call: ${path}`);
  }, {
    get(_target, property) {
      return unexpected(`${path}.${String(property)}`);
    },
    apply() {
      throw new Error(`Unexpected dependency call: ${path}`);
    }
  });
}

function makeDependencies(workItems) {
  const guardedWorkItems = new Proxy(workItems, {
    get(target, property, receiver) {
      if (Reflect.has(target, property)) return Reflect.get(target, property, receiver);
      return unexpected(`workItems.${String(property)}`);
    }
  });
  return new Proxy({ workItems: guardedWorkItems, messaging: undefined }, {
    get(target, property, receiver) {
      if (Reflect.has(target, property)) return Reflect.get(target, property, receiver);
      return unexpected(String(property));
    }
  });
}

function makeTools(kind, listShared) {
  return createFactoryMcpTools(
    { ...scope, kind },
    { publicOrigin, tools: makeDependencies({ listShared }) }
  );
}

function errorRecord(error) {
  return {
    name: typeof error?.name === "string" ? error.name : "Error",
    message: typeof error?.message === "string" ? error.message : String(error)
  };
}

async function capture(calls, run) {
  try {
    return { result: await run(), calls };
  } catch (error) {
    return { error: errorRecord(error), calls };
  }
}

async function captureFetch(detailsValue, failure) {
  const calls = [];
  const tools = makeTools("user", async (project) => {
    calls.push({ method: "listShared", project });
    return searchItems;
  });
  const inspect = tools.factory_inspect_work_item;
  inspect.execute = async (input, context) => {
    calls.push({ method: "inspect.execute", input, context });
    if (failure) throw failure;
    return detailsValue;
  };
  return capture(calls, () => tools.fetch.execute({ id: fetchId }, fetchContext));
}

const searchCalls = [];
const searchTools = makeTools("user", async (project) => {
  searchCalls.push({ method: "listShared", project });
  return searchItems;
});
const searchResult = await capture(searchCalls, () => searchTools.search.execute({ query }));

const searchFailureCalls = [];
const searchFailureTools = makeTools("user", async (project) => {
  searchFailureCalls.push({ method: "listShared", project });
  throw new Error(listErrorMessage);
});
const searchFailure = await capture(searchFailureCalls, () => searchFailureTools.search.execute({ query }));

const fetchResult = await captureFetch(details, null);
const emptyTitleResult = await captureFetch(emptyTitleDetails, null);
const missingTitleResult = await captureFetch(missingTitleDetails, null);
const inspectFailure = await captureFetch(null, new TypeError(inspectErrorMessage));

const unavailableCalls = [];
const unavailableTools = makeTools("worker", async (project) => {
  unavailableCalls.push({ method: "listShared", project });
  return searchItems;
});
const unavailableResult = await capture(unavailableCalls, () => unavailableTools.fetch.execute({ id: fetchId }, fetchContext));

const output = {
  input: {
    publicOrigin,
    scope,
    query,
    searchItems,
    fetchId,
    fetchContext,
    nestedEntries,
    detailsEntries,
    emptyTitleDetails,
    missingTitleDetails,
    listErrorMessage,
    inspectErrorMessage
  },
  search: searchResult,
  searchFailure,
  fetch: fetchResult,
  emptyTitleFetch: emptyTitleResult,
  missingTitleFetch: missingTitleResult,
  inspectFailure,
  unavailableFetch: unavailableResult
};

process.stdout.write(`${JSON.stringify(output, null, 2)}\n`);
