// Oracle for `RequestedDecision`: runs the shipped `validateFactoryRuleDecision` over raw
// `upsertLinkedWorkItem` decisions shaped like the integrations' default rules build them.
// Usage: node requested-decision.mjs LAB_DIR
// Loads LAB_DIR/dist/rules/validation.js and prints one JSON line per case, in table order:
//   { name, input, output } when validation accepts the decision, or { name, input, error }.
// `output` is the validated object exactly as the dispatcher receives it; JSON.stringify drops
// `undefined` keys, so an absent key here is an absent key in the shipped object.
import { pathToFileURL } from "node:url";
import path from "node:path";

const labDir = path.resolve(process.argv[2] ?? "");
const validation = await import(
  pathToFileURL(path.join(labDir, "dist/rules/validation.js")).href,
);
const { validateFactoryRuleDecision } = validation;

const ISSUE_META = {
  githubRepositoryId: 42,
  githubIssueNumber: 7,
  sourceCreatedAt: "2026-06-01T00:00:00.000Z",
  author: "octocat",
  state: "open",
  authorTrusted: true,
  autoStartCandidate: false,
  assignees: ["octocat"],
  labels: ["bug", "needs-triage"],
};

const base = (overrides = {}) => ({
  type: "upsertLinkedWorkItem",
  idempotencyKey: "ingress-1:issue-intake",
  board: "work",
  source: "github-issue",
  sourceKey: "github:42:issue:7",
  title: "Crash on start",
  url: "https://github.com/acme/app/issues/7",
  stage: "triage",
  metadata: ISSUE_META,
  ...overrides,
});

const CASES = [
  ["issue minimal", base()],
  ["issue with description", base({ description: "Steps to reproduce." })],
  ["url null", base({ url: null })],
  ["metadata omitted", base({ metadata: undefined })],
  ["metadata with null and nested arrays", base({
    metadata: { reviewers: [], labelsByColor: { red: ["a", null] }, deleted: null, count: 0 },
  })],
  ["metadata with undefined member", base({ metadata: { kept: "yes", dropped: undefined } })],
  ["skipRules true", base({ skipRules: true })],
  ["skipRules false is omitted", base({ skipRules: false })],
  ["pr closing an issue", base({
    idempotencyKey: "ingress-2:pr-intake",
    source: "github-pr",
    sourceKey: "github:42:pull-request:9",
    title: "Fix crash",
    url: "https://github.com/acme/app/pull/9",
    closesIssue: { workItemId: "card-7" },
    metadata: { githubPullRequestNumber: 9, factoryAuthored: false },
  })],
  ["pr attaching to a card", base({
    idempotencyKey: "ingress-3:pr-intake",
    source: "github-pr",
    sourceKey: "github:42:pull-request:10",
    url: "https://github.com/acme/app/pull/10",
    attachTo: { workItemId: "card-3" },
    metadata: { githubPullRequestNumber: 10 },
  })],
  ["gitlab merge request, description and claimKey", base({
    source: "gitlab-pr",
    sourceKey: "gitlab:9:merge-request:4",
    url: "https://gitlab.example/acme/app/-/merge_requests/4",
    description: "Adds the parser.",
    claimKey: "claim-1",
  })],
  ["manual source without url", base({ source: "manual", sourceKey: "manual:note-1", url: null })],
  ["rejects http-less url", base({ url: "ftp://example.test/x" })],
  ["rejects missing url", (() => { const d = base(); delete d.url; return d; })()],
  ["rejects missing stage", (() => { const d = base(); delete d.stage; return d; })()],
  ["rejects unknown source", base({ source: "trello-card" })],
  ["rejects non-boolean skipRules", base({ skipRules: "yes" })],
  ["rejects extra closesIssue key", base({ closesIssue: { workItemId: "c", extra: 1 } })],
  ["rejects unknown top-level key", base({ bogus: true })],
  ["rejects empty title", base({ title: "   " })],
];

for (const [name, input] of CASES) {
  try {
    const output = validateFactoryRuleDecision(structuredClone(input));
    process.stdout.write(`${JSON.stringify({ name, input, output })}\n`);
  } catch (error) {
    process.stdout.write(`${JSON.stringify({ name, input, error: error.message })}\n`);
  }
}
