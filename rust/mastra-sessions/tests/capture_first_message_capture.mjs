import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST;
if (!factoryDist) throw new Error("FACTORY_DIST must point to @mastra/factory/dist");
const source = pathToFileURL(resolve(factoryDist, "session/first-message-capture.js")).href;
const { observeSessionFirstMessage } = await import(source);
const cases = [
  {
    name: "signals_and_tool_before_first_user",
    sessionId: "session-1",
    events: [
      { type: "agent_start", message: { role: "user" } },
      { type: "message_start", message: { role: "signal" } },
      { type: "message_start", message: { role: "tool" } },
      { type: "message_start", message: {} },
      { type: "message_start", message: { role: "user" } },
      { type: "message_start", message: { role: "assistant" } },
    ],
    queuedAfterUnsubscribe: true,
    unsubscribeAtEnd: false,
  },
  {
    name: "assistant_is_a_conversational_message",
    sessionId: "session-2",
    events: [{ type: "message_start", message: { role: "assistant" } }],
    queuedAfterUnsubscribe: false,
    unsubscribeAtEnd: false,
  },
  {
    name: "missing_message_does_not_spend_capture",
    sessionId: "session-3",
    events: [
      { type: "message_start" },
      { type: "message_start", message: { role: "user" } },
    ],
    queuedAfterUnsubscribe: false,
    unsubscribeAtEnd: false,
  },
  {
    name: "no_conversational_message_returns_unsubscribe",
    sessionId: "session-4",
    events: [
      { type: "agent_start" },
      { type: "message_start", message: { role: "signal" } },
      { type: "message_start", message: { role: "tool" } },
    ],
    queuedAfterUnsubscribe: false,
    unsubscribeAtEnd: true,
  },
  {
    name: "missing_session_id_is_still_stored",
    sessionId: null,
    events: [{ type: "message_start", message: { role: "user" } }],
    queuedAfterUnsubscribe: false,
    unsubscribeAtEnd: false,
  },
  {
    name: "storage_rejection_is_warned",
    sessionId: "session-5",
    events: [{ type: "message_start", message: { role: "user" } }],
    queuedAfterUnsubscribe: false,
    unsubscribeAtEnd: false,
    storageFailure: "fixture storage rejection",
  },
];

const captured = [];
for (const testCase of cases) {
  const trace = [];
  const warnings = [];
  let listener;
  let active = false;
  const session = {
    identity: {
      getId: () => {
        trace.push({ effect: "readSessionId" });
        return testCase.sessionId ?? undefined;
      },
    },
    subscribe: (callback) => {
      listener = callback;
      active = true;
      trace.push({ effect: "subscribe" });
      return () => {
        active = false;
        trace.push({ effect: "unsubscribe" });
      };
    },
  };
  const sourceControl = {
    sessions: {
      markFirstMessage: (input) => {
        trace.push({ effect: "markFirstMessage", input });
        return testCase.storageFailure
          ? Promise.reject(new Error(testCase.storageFailure))
          : Promise.resolve();
      },
    },
  };
  const originalWarn = console.warn;
  console.warn = (message, error) => {
    warnings.push({
      effect: "console.warn",
      message,
      error: { name: error.name, message: error.message },
    });
  };
  try {
    const unsubscribe = observeSessionFirstMessage(session, { sourceControl });
    for (const event of testCase.events) {
      if (!active) continue;
      try {
        listener(event);
      } catch (error) {
        trace.push({ effect: "listener_error", name: error.name });
      }
    }
    if (testCase.queuedAfterUnsubscribe) {
      try {
        listener({ type: "message_start", message: { role: "assistant" } });
      } catch (error) {
        trace.push({ effect: "listener_error", name: error.name });
      }
    }
    if (testCase.unsubscribeAtEnd) unsubscribe();
    await Promise.resolve();
  } finally {
    console.warn = originalWarn;
  }
  trace.push(...warnings);
  captured.push({ ...testCase, trace });
}

console.log(
  JSON.stringify(
    { source: "dist/session/first-message-capture.js observeSessionFirstMessage", cases: captured },
    null,
    2,
  ),
);
