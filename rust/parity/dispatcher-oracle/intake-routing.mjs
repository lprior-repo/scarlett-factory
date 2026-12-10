// Event-move oracle for the shipped @mastra/factory boards/intake-routing.js.
// Usage: node intake-routing.mjs LAB_DIR FIXTURE_JSON
// Compiles each declaration in FIXTURE_JSON (`boards[].decl`, the captured board_original.json)
// with the shipped defineBoard, then runs planEventMove over route tables, status events, card
// items and fallbacks, recording the plan and every skip it reported. Also records the placesNewCards,
// placesArrival and closedIssueRuleFacts answers. One JSON line per case, for intake-routing.jsonl.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import path from "node:path";

const labDir = path.resolve(process.argv[2] ?? "");
const fixture = JSON.parse(readFileSync(process.argv[3] ?? "", "utf8"));
const dist = (rel) => import(pathToFileURL(path.join(labDir, "dist", rel)).href);
const { defineBoard } = await dist("boards/define-board.js");
const intake = await dist("boards/intake-routing.js");

const compiled = fixture.boards.map(({ decl }) => ({ board: defineBoard(decl), keys: Object.keys(decl.phases) }));
const boards = compiled.map(({ board }) => board);
const registry = new Map(boards.map((board) => [board.id, board]));
const withDefined = (object) => Object.fromEntries(Object.entries(object).filter(([, value]) => value !== null && value !== undefined));

const EVENTS = [
  { type: "work_item.updated", labels: { added: ["Ready"], removed: [] }, assignees: { added: [], removed: ["ada"] } },
  { type: "work_item.reopened", reason: "completed" },
  { type: "work_item.closed", reason: "canceled" },
  { type: "pull_request.opened" },
  { type: "pull_request.updated" },
  { type: "pull_request.merged" },
  { type: "pull_request.closed" },
  { type: "pull_request_review.submitted" },
];
const PULL_REQUEST_TRUSTED = [null, true, false];
const CLOSED_ISSUE = [null, { phase: "__first__", hasPullRequest: true }];
const FALLBACK = [null, { stage: null }, { stage: "__first__" }];
const FULL = [false, true];

const leaf = (field, operator, value) => ({ field, operator, value });

const routeTables = (home, other, phases) => {
  const first = phases[0];
  const last = phases[phases.length - 1];
  return [
    [
      { id: "pr-opened", name: "Files pull requests", enabled: true, on: ["pull_request.opened"], target: { boardKey: home.id, phaseKey: last } },
      { id: "ready", enabled: true, on: ["work_item.updated"], when: { operator: "AND", conditions: [leaf("item.labels", "contains", "ready")] }, target: { boardKey: home.id, phaseKey: first } },
      { id: "disabled", enabled: false, on: ["work_item.updated"], target: { boardKey: home.id, phaseKey: first } },
      { id: "elsewhere", name: "Other board", enabled: true, on: ["work_item.closed", "pull_request.merged"], target: { boardKey: home.id, moveToBoardKey: other.id } },
      { id: "ghost-board", enabled: true, on: ["work_item.reopened"], target: { boardKey: home.id, moveToBoardKey: "ghost" } },
      { id: "missing-phase", enabled: true, on: ["work_item.reopened"], target: { boardKey: home.id, phaseKey: "nope" } },
      { id: "gated", enabled: true, outsiderPullRequestsGated: true, on: ["pull_request.updated", "pull_request_review.submitted"], target: { boardKey: home.id, phaseKey: first } },
      { id: "closes-issue", enabled: true, on: ["pull_request.closed"], when: { operator: "AND", conditions: [leaf("closedIssue.hasPullRequest", "equals", true)] }, target: { boardKey: home.id, phaseKey: first } },
      { id: "untrusted-pr", enabled: true, on: ["pull_request.updated"], when: { operator: "AND", conditions: [leaf("pullRequest.trusted", "equals", true)] }, target: { boardKey: home.id, phaseKey: last } },
    ],
    [
      { id: "only-last", enabled: true, on: ["work_item.updated", "work_item.reopened"], target: { boardKey: home.id, phaseKey: last } },
    ],
  ];
};

const emit = (line) => process.stdout.write(`${JSON.stringify(line)}\n`);

for (const { board: home, keys } of compiled) {
  if (keys.length === 0) continue;
  const other = boards.find((board) => board.id !== home.id) ?? home;
  const expand = (value) => (value === "__first__" ? keys[0] : value);
  const tables = routeTables(home, other, keys);
  tables.forEach((routes, tableIndex) => {
    const items = [{ board: home.id, stages: [], metadata: {} }, ...keys.map((stage) => ({ board: home.id, stages: [stage], metadata: { labels: ["ready"] } }))];
    for (const event of EVENTS) {
      for (const pullRequestTrusted of PULL_REQUEST_TRUSTED) {
        for (const closed of CLOSED_ISSUE) {
          const closedIssue = closed && { phase: expand(closed.phase), hasPullRequest: closed.hasPullRequest };
          for (const item of items) {
            for (const fallback of FALLBACK) {
              for (const full of FULL) {
                const expandedFallback = fallback && fallback.stage === "__first__" ? { stage: keys[0] } : fallback;
                const skipped = [];
                const eventInput = withDefined({ ...event, pullRequestTrusted, closedIssue });
                const plan = intake.planEventMove(
                  { routes, event: eventInput, item, registry, fallback: expandedFallback ?? undefined, onSkip: (skip) => skipped.push(skip) },
                  { full },
                );
                emit({
                  home: home.id,
                  table: tableIndex,
                  routes,
                  input: { event, pullRequestTrusted, closedIssue: closedIssue ?? null },
                  item,
                  fallback: expandedFallback ?? null,
                  full,
                  expected: { plan, skipped },
                });
              }
            }
          }
        }
      }
    }
    // Helpers that read one route on its own.
    for (const route of routes) {
      emit({ helper: "placesNewCards", route, expected: intake.placesNewCards(route) });
      for (const source of [null, "issue", "pull_request"]) {
        const facts = source === null ? {} : { "source.kind": source };
        emit({ helper: "placesArrival", route, facts, expected: intake.placesArrival(route, facts) });
      }
    }
  });
  for (const closed of [null, { stages: [keys[0]], sources: [] }, { stages: [keys[0], keys[keys.length - 1]], sources: [] }]) {
    emit({ helper: "closedIssueRuleFacts", closedIssue: closed, expected: intake.closedIssueRuleFacts(closed ?? undefined) });
  }
}
