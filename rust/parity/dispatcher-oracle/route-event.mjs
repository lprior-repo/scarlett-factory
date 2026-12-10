// Pure route-planning oracle for the shipped @mastra/factory rule engine.
// Usage: node route-event.mjs LAB_DIR
// Loads LAB_DIR/node_modules/@mastra/factory/dist/packages/_internals/factory-contract/dist/index.js
// and evaluates a fixed case table through explainRuleGroup / evaluateRuleGroup / testsField /
// eventRuleFacts / eventMovesCard. One JSON line per case, in table order, so the Rust port can be
// compared case by case. The shared dispatcher driver (drive.mjs) covers the stateful effects.
import { pathToFileURL } from "node:url";
import path from "node:path";

const labDir = path.resolve(process.argv[2] ?? "");
const contract = await import(
  pathToFileURL(
    path.join(labDir, "dist/packages/_internals/factory-contract/dist/index.js"),
  ).href,
);

const OPERATORS = [
  "exists", "not_exists", "equals", "not_equals", "contains", "not_contains",
  "in", "not_in", "greater_than", "less_than", "greater_than_or_equal", "less_than_or_equal",
];

const FACTS = {
  "item.labels": ["Bug", " urgent ", "ready"],
  "item.title": "Fix The Parser",
  "item.trusted": true,
  "item.hasPullRequest": false,
  "item.size": 7,
  "event.type": "work_item.updated",
  "event.reason": null,
  "event.labels.added": ["Needs Review"],
  "event.labels.removed": [],
  "card.phase": "build",
  "pullRequest.trusted": false,
  "author.trusted": true,
  "source.kind": "issue",
};

// Values a case compares against. Deliberately mixes case, whitespace, numbers, lists.
const VALUES = ["bug", "BUG", " Urgent", "build", 7, 3, "fix", true, false, null, ["bug", "ready"], []];

const cases = [];
for (const operator of OPERATORS) {
  for (const field of [...Object.keys(FACTS), "missing.field"]) {
    for (const value of VALUES) {
      cases.push({ group: { operator: "AND", conditions: [{ field, operator, value }] } });
    }
  }
}
// Renamed field: a stored author.trusted reads item.trusted.
cases.push({ group: { operator: "AND", conditions: [{ field: "author.trusted", operator: "equals", value: true }] } });
cases.push({ group: { operator: "AND", conditions: [{ field: "author.trusted", operator: "equals", value: false }] } });
// Nested groups, both operators, mixed leaves.
const leaf = (field, operator, value) => ({ field, operator, value });
cases.push({ group: { operator: "OR", conditions: [leaf("item.labels", "contains", "bug"), leaf("item.size", "less_than", 3)] } });
cases.push({ group: { operator: "AND", conditions: [leaf("item.labels", "contains", "bug"), { operator: "OR", conditions: [leaf("card.phase", "equals", "review"), leaf("source.kind", "equals", "issue")] }] } });
cases.push({ group: { operator: "OR", conditions: [leaf("missing.field", "equals", "x"), { operator: "AND", conditions: [leaf("item.trusted", "equals", true)] }] } });
cases.push({ group: { operator: "AND", conditions: [] } });
cases.push({ group: null });
cases.push({ group: undefined });
// Event facts, as eventRuleFacts builds them from an event.
const eventFacts = (event) => ({ ...FACTS, ...contract.eventRuleFacts(event) });
const events = [
  { type: "work_item.updated", labels: { added: ["Needs Review"], removed: [] }, assignees: { added: [], removed: ["ada"] } },
  { type: "work_item.reopened", reason: "completed" },
  { type: "pull_request.merged", pullRequestTrusted: true },
];
for (const event of events) {
  for (const group of [
    { operator: "AND", conditions: [leaf("event.type", "equals", event.type)] },
    { operator: "AND", conditions: [leaf("event.labels.added", "contains", "needs review")] },
    { operator: "OR", conditions: [leaf("event.reason", "exists", null), leaf("event.assignees.removed", "in", ["ada"])] },
  ]) {
    cases.push({ group, facts: eventFacts(event) });
  }
}

const emit = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);
for (const testCase of cases) {
  const facts = testCase.facts ?? FACTS;
  const group = testCase.group;
  const explained = contract.explainRuleGroup(group ?? undefined, facts);
  emit({
    group,
    facts,
    matched: contract.evaluateRuleGroup(group ?? undefined, facts),
    explainedMatched: explained.matched,
    failed: explained.failed,
  });
}

const moves = [];
for (const type of ["work_item.reopened", "work_item.closed", "pull_request.merged", "pull_request.closed", "pull_request.updated", "work_item.updated"]) {
  for (const finished of [true, false]) moves.push({ type, finished, moves: contract.eventMovesCard(type, finished) });
}
emit({ eventMovesCard: moves });
emit({
  testsField: [
    contract.testsField({ operator: "AND", conditions: [leaf("item.labels", "contains", "bug")] }, "item.labels"),
    contract.testsField({ operator: "OR", conditions: [{ operator: "AND", conditions: [leaf("pullRequest.trusted", "equals", true)] }] }, "pullRequest.trusted"),
    contract.testsField({ operator: "AND", conditions: [leaf("item.labels", "contains", "bug")] }, "item.title"),
  ],
});

// Event-side intake helpers from boards/intake-routing.js, one record per case, under "eventRouting".
const intakeRouting = await import(pathToFileURL(path.join(labDir, "dist/boards/intake-routing.js")).href);
const withDefined = (object) => Object.fromEntries(Object.entries(object).filter(([, value]) => value !== null));
const boolOrNull = [null, true, false];
const sourceKinds = [null, "issue", "pull_request"];
const eventKinds = ["pull_request.opened", "pull_request.updated", "pull_request.merged", "pull_request.closed", "pull_request_review.submitted", "work_item.updated"];
for (const type of eventKinds) {
  for (const actorTrusted of boolOrNull) {
    for (const pullRequestTrusted of boolOrNull) {
      for (const sourceKind of sourceKinds) {
        const event = withDefined({ type, actorTrusted, pullRequestTrusted });
        const cardFacts = sourceKind === null ? {} : { "source.kind": sourceKind };
        emit({
          eventRouting: "untrusted",
          input: { type, actorTrusted, pullRequestTrusted, sourceKind },
          untrustedPullRequest: intakeRouting.untrustedPullRequestEvent(event),
          untrustedLinkedPullRequest: intakeRouting.untrustedLinkedPullRequestEvent(event, cardFacts),
          isPullRequestEvent: contract.isPullRequestEvent(type),
        });
      }
    }
  }
}
const routeTable = [
  { id: "a", enabled: true, on: ["pull_request.opened"], target: { boardKey: "delivery" } },
  { id: "b", enabled: false, on: ["work_item.updated"], target: { boardKey: "intake" } },
  { id: "c", enabled: true, on: ["pull_request.merged", "work_item.closed"], target: { boardKey: "intake" } },
];
for (const type of [...eventKinds, "work_item.closed"]) {
  for (const boardId of ["delivery", "intake", "other"]) {
    emit({
      eventRouting: "routes",
      input: { type, boardId },
      routes: routeTable,
      routesHandle: intakeRouting.routesHandleEvent(routeTable, { type }, { id: boardId }),
    });
  }
}
