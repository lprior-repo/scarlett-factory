// Records the shipped plugin loader's output for rust/parity/plugin-registry-inputs.jsonl.
// Usage: node plugin-registry-record.mjs <inputs.jsonl> <out.jsonl>
// Reads only; writes fixtures under a fresh temp root and replaces that root with "<ROOT>".
import fs from "fs";
import os from "os";
import path from "path";

const LOADER = process.env.SCARLETT_PLUGIN_LOADER ?? "/home/lewis/src/Scarlett/node_modules/@mastra/code-sdk/dist/plugins/loader.js";
const { loadPlugins } = await import(LOADER);
const [inputPath, outPath] = process.argv.slice(2);
const cases = fs.readFileSync(inputPath, "utf8").split("\n").filter(Boolean).map((line) => JSON.parse(line));
const lines = [];
const PINNED_MTIME = 1767225600.5; // seconds; plugin_oracle.rs pins the same instant.
for (const testCase of cases) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "plugin-oracle-"));
  for (const dir of testCase.dirs ?? []) fs.mkdirSync(path.join(root, dir), { recursive: true });
  for (const [rel, content] of Object.entries(testCase.files)) {
    const target = path.join(root, rel);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, typeof content === "string" ? content : `${JSON.stringify(content, null, 2)}\n`);
    fs.utimesSync(target, PINNED_MTIME, PINNED_MTIME);
  }
  const plugins = await loadPlugins({ homeDir: path.join(root, "home"), projectRoot: path.join(root, "project") });
  const rows = plugins.map((p) => {
    const row = {
      id: p.id,
      scope: p.scope,
      status: p.status,
      error: p.error === undefined ? null : p.error,
    };
    if (p.status === "active") {
      row.instructions = p.instructions ?? null;
      row.skillPaths = p.skillPaths ?? [];
      row.commandPaths = p.commandPaths ?? [];
      row.toolNames = p.toolNames ?? [];
    }
    return row;
  });
  const json = JSON.stringify({ name: testCase.name, plugins: rows });
  lines.push(json.split(root).join("<ROOT>"));
  fs.rmSync(root, { recursive: true, force: true });
}
fs.writeFileSync(outPath, `${lines.join("\n")}\n`);
console.log(`wrote ${lines.length} case(s) to ${outPath}`);
