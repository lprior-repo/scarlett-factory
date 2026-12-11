import { getDynamicMemory } from "@mastra/code-sdk/agents/memory";
import { RequestContext } from "@mastra/core/request-context";

const storage = { id: "dump", getStore: async () => undefined };
const vector = { id: "dump-vector" };
const memoryFor = getDynamicMemory(storage, vector, undefined, undefined);

function dump(label, { factoryProjectId }) {
  const requestContext = new RequestContext();
  requestContext.set("controller", {
    getState: () => ({ factoryProjectId }),
    session: { modelId: "openai/gpt-6-luna" },
    threadId: "t",
  });
  const memory = memoryFor({ requestContext });
  const redact = (v) => {
    if (typeof v === "function") return `[function ${v.name || "anonymous"}]`;
    if (Array.isArray(v)) return v.map(redact);
    if (v && typeof v === "object" && v.constructor && v.constructor.name !== "Object") return `[${v.constructor.name}]`;
    if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, redact(x)]));
    return v;
  };
  return { label, observationalMemory: redact(memory.threadConfig.observationalMemory), workingMemory: redact(memory.threadConfig.workingMemory) };
}

console.log(JSON.stringify([dump("factory-thread", { factoryProjectId: "fixture-project" })], null, 2));
