// Landing-phase oracle for the shipped @mastra/factory board helpers.
// Usage: node landing.mjs LAB_DIR FIXTURE_JSON
// Compiles every declaration in FIXTURE_JSON (`boards[].decl`, the captured board_original.json)
// with the shipped defineBoard, then evaluates landingPhase and resumeLandingPhase over every
// phase key plus absent, empty and unknown phases, for issue, pull request and unknown source
// kinds, with and without a carried pull request. One JSON line per case, for landing.jsonl.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";
import path from "node:path";

const labDir = path.resolve(process.argv[2] ?? "");
const fixture = JSON.parse(readFileSync(process.argv[3] ?? "", "utf8"));
const dist = (rel) => import(pathToFileURL(path.join(labDir, "dist", rel)).href);
const { defineBoard } = await dist("boards/define-board.js");
const { landingPhase, resumeLandingPhase } = await dist("boards/intake-routing.js");

const SOURCE_KINDS = [undefined, "pull_request", "issue", "other"];
const CARRIES = [false, true];

for (const { label, decl } of fixture.boards) {
  const board = defineBoard(decl);
  const phases = [...Object.keys(decl.phases), "", "missing", null, undefined];
  for (const phase of phases) {
    for (const sourceKind of SOURCE_KINDS) {
      const facts = sourceKind === undefined ? {} : { "source.kind": sourceKind };
      for (const carries of CARRIES) {
        const record = {
          label,
          phase: phase ?? null,
          sourceKind: sourceKind ?? null,
          carries,
          landing: landingPhase(board, phase),
          resume: resumeLandingPhase(board, phase, facts, carries),
        };
        console.log(JSON.stringify(record));
      }
    }
  }
}
