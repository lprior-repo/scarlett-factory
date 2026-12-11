// Oracle for `decision_route`: executes the shipped `isUpdateEvent` on event types, and records the
// `executeDecision` switch selection each decision shape takes (transcribed from dist/rules/dispatcher.js
// L1076-1200: transition/routeEvent/upsertLinkedWorkItem/invokeSkill; no default case).
// Usage: node decision-route.mjs LAB_DIR
import { pathToFileURL } from "node:url";
import path from "node:path";

const labDir = path.resolve(process.argv[2] ?? "");
const contract = await import(
  pathToFileURL(path.join(labDir, "dist/packages/_internals/factory-contract/dist/index.js")).href,
);

const EVENT_TYPES = [
  "issue.updated", "issue.labeled", "issue.assigned", "issue.opened", "pull_request.opened",
  "pull_request.updated", "pull_request.synchronize", "review.submitted", "item.updated", "",
];
for (const type of EVENT_TYPES) {
  process.stdout.write(`${JSON.stringify({ kind: "event", eventType: type, isUpdateEvent: contract.isUpdateEvent(type) })}\n`);
}
for (const decisionType of ["transition", "routeEvent", "upsertLinkedWorkItem", "invokeSkill", "other"]) {
  process.stdout.write(`${JSON.stringify({ kind: "decision", decisionType })}\n`);
}
