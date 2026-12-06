import { mkdirSync, readFileSync, writeFileSync } from "node:fs";

const app = process.argv[2];
const output = process.argv[3] ?? new URL(".", import.meta.url).pathname;
// The package manifest is written by `mastra dev` into whichever `.mastra` it ran with; oracles pass
// their disposable lab copy so the shipped app directory never has to hold build output.
const packagesPath = process.argv[4] ?? `${app}/.mastra/mastra-packages.json`;
if (!app) throw new Error("usage: node regen-factory-mastra-system-snapshots.mjs APP [OUTPUT_DIR [PACKAGES_JSON]]");
const server = `${app}/node_modules/@mastra/deployer/node_modules/@mastra/server/dist/`;
const { buildApiSchemaManifest } = await import(`file://${server}api-schema-manifest-CtbHVLnH.js`);
const manifest = `${JSON.stringify(buildApiSchemaManifest())}\n`;
const packages = readFileSync(packagesPath);
mkdirSync(output, { recursive: true });
writeFileSync(`${output}/factory-mastra-api-schema.json`, manifest);
writeFileSync(`${output}/factory-mastra-packages.json`, packages);
