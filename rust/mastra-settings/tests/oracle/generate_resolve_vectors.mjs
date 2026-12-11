// Records Node's ESM resolution for plugin specifiers: `import.meta.resolve` from a real module in
// a fixture tree. Usage (Node 24.14.0): node generate_resolve_vectors.mjs > ../fixtures/resolve/vectors.jsonl
// Each case materializes its files under a fresh temp root; the root is written as "<ROOT>" in
// every path, both in specifiers and in results, so the Rust replay can substitute its own root.
import fs from "fs";
import os from "os";
import path from "path";
import { pathToFileURL, fileURLToPath } from "url";

const cases = [
  { name: "node_path_bare", files: {}, base: "entry.mjs", specifier: "path" },
  { name: "node_path_prefixed", files: {}, base: "entry.mjs", specifier: "node:path" },
  { name: "node_unknown_builtin", files: {}, base: "entry.mjs", specifier: "node:nope" },
  { name: "relative_exact", files: { "a.js": "export {}" }, base: "entry.mjs", specifier: "./a.js" },
  { name: "relative_missing", files: {}, base: "entry.mjs", specifier: "./missing.js" },
  { name: "relative_no_extension", files: { "a.js": "export {}" }, base: "entry.mjs", specifier: "./a" },
  { name: "parent_relative", files: { "lib/x.mjs": "export {}" }, base: "sub/entry.mjs", specifier: "../lib/x.mjs" },
  { name: "absolute_path", files: { "abs.js": "export {}" }, base: "entry.mjs", specifier: "<ROOT>/abs.js" },
  { name: "file_url", files: { "f.js": "export {}" }, base: "entry.mjs", specifier: "file://<ROOT>/f.js" },
  { name: "directory_import", files: { "dir/index.js": "export {}" }, base: "entry.mjs", specifier: "./dir" },
  { name: "package_missing", files: {}, base: "entry.mjs", specifier: "nope-pkg" },
  { name: "package_main_index", files: { "node_modules/pkg/package.json": "{\"main\":\"lib/main.js\"}", "node_modules/pkg/lib/main.js": "export {}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "package_main_extension_probe", files: { "node_modules/pkg/package.json": "{\"main\":\"lib/main\"}", "node_modules/pkg/lib/main.js": "export {}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "package_main_index_fallback", files: { "node_modules/pkg/package.json": "{\"main\":\"missing.js\"}", "node_modules/pkg/index.js": "export {}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "package_no_manifest_index", files: { "node_modules/pkg/index.js": "export {}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "package_subpath_no_exports", files: { "node_modules/pkg/sub.js": "export {}" }, base: "entry.mjs", specifier: "pkg/sub.js" },
  { name: "package_subpath_no_exports_no_extension", files: { "node_modules/pkg/sub.js": "export {}" }, base: "entry.mjs", specifier: "pkg/sub" },
  { name: "exports_string", files: { "node_modules/pkg/package.json": "{\"exports\":\"./main.js\"}", "node_modules/pkg/main.js": "export {}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "exports_string_subpath_rejected", files: { "node_modules/pkg/package.json": "{\"exports\":\"./main.js\"}", "node_modules/pkg/main.js": "export {}" }, base: "entry.mjs", specifier: "pkg/main.js" },
  { name: "exports_conditions_import_before_require", files: { "node_modules/pkg/package.json": "{\"exports\":{\"require\":\"./r.cjs\",\"import\":\"./i.mjs\"}}", "node_modules/pkg/r.cjs": "", "node_modules/pkg/i.mjs": "export {}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "exports_conditions_key_order", files: { "node_modules/pkg/package.json": "{\"exports\":{\"default\":\"./d.js\",\"import\":\"./i.mjs\"}}", "node_modules/pkg/d.js": "", "node_modules/pkg/i.mjs": "export {}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "exports_no_matching_condition", files: { "node_modules/pkg/package.json": "{\"exports\":{\"require\":\"./r.cjs\"}}", "node_modules/pkg/r.cjs": "" }, base: "entry.mjs", specifier: "pkg" },
  { name: "exports_subpath_map", files: { "node_modules/pkg/package.json": "{\"exports\":{\".\":\"./main.js\",\"./feat\":\"./src/feat.js\"}}", "node_modules/pkg/main.js": "", "node_modules/pkg/src/feat.js": "" }, base: "entry.mjs", specifier: "pkg/feat" },
  { name: "exports_subpath_not_defined", files: { "node_modules/pkg/package.json": "{\"exports\":{\".\":\"./main.js\"}}", "node_modules/pkg/main.js": "" }, base: "entry.mjs", specifier: "pkg/nope" },
  { name: "exports_wildcard", files: { "node_modules/pkg/package.json": "{\"exports\":{\"./features/*\":\"./src/features/*.js\"}}", "node_modules/pkg/src/features/x.js": "" }, base: "entry.mjs", specifier: "pkg/features/x" },
  { name: "exports_wildcard_missing_target", files: { "node_modules/pkg/package.json": "{\"exports\":{\"./features/*\":\"./src/features/*.js\"}}" }, base: "entry.mjs", specifier: "pkg/features/x" },
  { name: "exports_null_target", files: { "node_modules/pkg/package.json": "{\"exports\":{\".\":\"./main.js\",\"./hidden\":null}}", "node_modules/pkg/main.js": "" }, base: "entry.mjs", specifier: "pkg/hidden" },
  { name: "exports_array_fallback", files: { "node_modules/pkg/package.json": "{\"exports\":[\"./missing.js\",\"./ok.js\"]}", "node_modules/pkg/ok.js": "" }, base: "entry.mjs", specifier: "pkg" },
  { name: "scoped_package_subpath", files: { "node_modules/@scope/pkg/package.json": "{\"exports\":{\"./sub\":\"./s.js\"}}", "node_modules/@scope/pkg/s.js": "" }, base: "entry.mjs", specifier: "@scope/pkg/sub" },
  { name: "imports_subpath", files: { "package.json": "{\"imports\":{\"#internal\":\"./internal.js\"}}", "internal.js": "" }, base: "entry.mjs", specifier: "#internal" },
  { name: "imports_not_defined", files: { "package.json": "{\"imports\":{\"#internal\":\"./internal.js\"}}" }, base: "entry.mjs", specifier: "#nope" },
  { name: "nested_node_modules_lookup", files: { "node_modules/pkg/index.js": "" }, base: "app/entry.mjs", specifier: "pkg" },
  { name: "exports_module_sync_condition", files: { "node_modules/pkg/package.json": "{\"exports\":{\"module-sync\":\"./s.mjs\",\"default\":\"./d.js\"}}", "node_modules/pkg/s.mjs": "", "node_modules/pkg/d.js": "" }, base: "entry.mjs", specifier: "pkg" },
  { name: "imports_wildcard", files: { "package.json": "{\"imports\":{\"#lib/*\":\"./src/*.js\"}}", "src/util.js": "" }, base: "entry.mjs", specifier: "#lib/util" },
  { name: "imports_bare_target", files: { "package.json": "{\"imports\":{\"#dep\":\"dep-pkg\"}}", "node_modules/dep-pkg/index.js": "" }, base: "entry.mjs", specifier: "#dep" },
  { name: "imports_no_package_scope", files: {}, base: "entry.mjs", specifier: "#x" },
  { name: "imports_nested_package_scope", files: { "package.json": "{\"imports\":{\"#a\":\"./a.js\"}}", "pkg-dir/package.json": "{}", "pkg-dir/entry.mjs": "", "pkg-dir/a.js": "" }, base: "pkg-dir/entry.mjs", specifier: "#a" },
  { name: "package_no_main_no_index", files: { "node_modules/pkg/package.json": "{\"main\":\"lib/nope.js\"}" }, base: "entry.mjs", specifier: "pkg" },
  { name: "package_subpath_hint_mjs", files: { "node_modules/pkg/sub.mjs": "export {}" }, base: "entry.mjs", specifier: "pkg/sub" },
  { name: "package_subpath_hint_json", files: { "node_modules/pkg/data.json": "{}" }, base: "entry.mjs", specifier: "pkg/data" },
  { name: "package_subpath_hint_node", files: { "node_modules/pkg/addon.node": "" }, base: "entry.mjs", specifier: "pkg/addon" },
  { name: "package_no_manifest_no_index", files: { "node_modules/pkg/other.js": "" }, base: "entry.mjs", specifier: "pkg" },
  { name: "builtin_bare_fs", files: {}, base: "entry.mjs", specifier: "fs" },
  { name: "builtin_prefixed_fs", files: {}, base: "entry.mjs", specifier: "node:fs" },
  { name: "builtin_bare_underscore", files: {}, base: "entry.mjs", specifier: "_http_agent" },
  { name: "builtin_bare_subpath", files: {}, base: "entry.mjs", specifier: "path/posix" },
  { name: "builtin_prefixed_subpath", files: {}, base: "entry.mjs", specifier: "node:fs/promises" },
  { name: "builtin_prefixed_scheme_only_test", files: {}, base: "entry.mjs", specifier: "node:test" },
  { name: "builtin_prefixed_scheme_only_sqlite", files: {}, base: "entry.mjs", specifier: "node:sqlite" },
  { name: "builtin_bare_scheme_only_test", files: {}, base: "entry.mjs", specifier: "test" },
  { name: "builtin_bare_scheme_only_sea", files: {}, base: "entry.mjs", specifier: "sea" },
  { name: "builtin_prefixed_unknown_subpath", files: {}, base: "entry.mjs", specifier: "node:fs/nope" },
  { name: "builtin_prefixed_double_scheme", files: {}, base: "entry.mjs", specifier: "node:node:fs" },
];

const PINNED_MTIME = new Date(1767225600500);
const PROBE = "export const resolve = (s) => import.meta.resolve(s);\nexport const load = (s) => import(s);\n";
const out = [];
for (const testCase of cases) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "resolve-oracle-"));
  const files = { ...testCase.files, [testCase.base]: PROBE };
  for (const [rel, content] of Object.entries(files)) {
    const target = path.join(root, rel);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    fs.writeFileSync(target, content);
    fs.utimesSync(target, PINNED_MTIME, PINNED_MTIME);
  }
  const { resolve, load } = await import(pathToFileURL(path.join(root, testCase.base)).href);
  const specifier = testCase.specifier.split("<ROOT>").join(root);
  let result;
  try {
    await load(specifier);
    const url = resolve(specifier);
    const asPath = url.startsWith("file:") ? fileURLToPath(url) : url;
    result = { ok: asPath.split(root).join("<ROOT>") };
  } catch (err) {
    result = { error: err.message.split(root).join("<ROOT>") };
  }
  out.push(JSON.stringify({ name: testCase.name, base: testCase.base, specifier: testCase.specifier, files, ...result }));
  fs.rmSync(root, { recursive: true, force: true });
}
process.stdout.write(`${out.join("\n")}\n`);
