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
