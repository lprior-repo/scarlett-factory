// Capture driver: runs the installed `occupiedPhasesOf` (`dist/boards/project-boards.js`) over
// scripted work-item lists and prints `tests/fixtures/occupied_phases_capture.json`.
//
//   MASTRA_LAB=/home/lewis/.cache/scarlett-VelvetIntegrate-lab/node_modules \
//     /home/lewis/.local/share/mise/installs/node/24.14.0/bin/node tests/capture_occupied_phases.mjs \
//     > tests/fixtures/occupied_phases_capture.json
// A case's `result` is the original's return (null, or the Map of Sets as [board, [phase...]] pairs
// in iteration order); the Rust replay feeds `legacyBackfillPending` and `items` verbatim.
import { homedir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const LAB = process.env.MASTRA_LAB ?? join(homedir(), ".cache/scarlett-VelvetIntegrate-lab/node_modules");
const { occupiedPhasesOf } = await import(pathToFileURL(join(LAB, "@mastra/factory/dist/boards/project-boards.js")).href);

const item = (board, ...stages) => ({ board, stages });
const CASES = [
  ["no-items", false, []],
  ["backfill-pending-hides-items", true, [item("work", "intake")]],
  ["one-board-phases-in-first-seen-order", false, [item("work", "intake"), item("work", "planning"), item("work", "todo")]],
  ["repeated-phase-is-kept-once", false, [item("work", "intake"), item("work", "intake", "planning"), item("work", "planning", "intake")]],
  ["boards-in-first-seen-order", false, [item("review", "a"), item("work", "b"), item("review", "c"), item("app", "d"), item("work", "b", "e")]],
  ["item-in-several-stages", false, [item("work", "x", "y", "x", "z")]],
  ["item-without-stages-still-names-its-board", false, [item("work"), item("app", "q")]],
];

const cases = [];
for (const [name, legacyBackfillPending, items] of CASES) {
  const occupied = await occupiedPhasesOf({ legacyBackfillPending, listWith: async () => items })({}, {});
  cases.push({
    name,
    legacyBackfillPending,
    items,
    result: occupied === null ? null : [...occupied].map(([board, phases]) => [board, [...phases]]),
  });
}
console.log(JSON.stringify({ capturedFrom: { driver: "tests/capture_occupied_phases.mjs", node: process.version }, cases }, null, 2));
