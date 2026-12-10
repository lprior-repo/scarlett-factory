// Generates factory-mastra-listing.json: the exact responses of the shipped
// app's registry-listing workflow tools (list-available-tools,
// list-available-workflows, list-available-classifiers), captured by calling
// the original tool implementations against a live Mastra instance booted from
// the shipped app on a throwaway PostgreSQL cluster.
//
//   node rust/parity/generate-mastra-listing.mjs --lab <lab-dir>          # write
//   node rust/parity/generate-mastra-listing.mjs --lab <lab-dir> --check  # fail on drift
//
// <lab-dir> is an installed copy of the shipped app (node_modules included).
// Key order is preserved exactly as the original produces it.

import { spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const outPath = join(here, 'factory-mastra-listing.json');

const args = process.argv.slice(2);
const labIndex = args.indexOf('--lab');
if (labIndex < 0 || !args[labIndex + 1]) throw new Error('usage: --lab <lab-dir> [--check]');
const lab = args[labIndex + 1];
const check = args.includes('--check');

function freePort() {
  return new Promise((resolve, reject) => {
    const server = createServer();
    server.unref();
    server.on('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
  });
}

function run(command, commandArgs) {
  const result = spawnSync(command, commandArgs, { encoding: 'utf8' });
  if (result.status !== 0) throw new Error(`${command} failed: ${result.stderr || result.stdout}`);
  return result.stdout;
}

// Same environment the parity oracle boots the original with (env -i), so the
// registry matches the one the oracle records.
function bootEnv(path, home, databaseUrl) {
  return {
    PATH: path,
    HOME: home,
    DATABASE_URL: databaseUrl,
    SCARLETT_PARITY_DISPOSABLE_DB: 'yes',
    MASTRA_TELEMETRY_DISABLED: '1',
    FACTORY_CREDENTIAL_ENCRYPTION_KEY: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
    FACTORY_STATE_SECRET: 'oracle-local-only',
    MASTRA_AUTO_REFRESH_PROVIDERS: 'false',
  };
}

async function generate() {
  const port = await freePort();
  const root = mkdtempSync(join(process.env.TMPDIR || tmpdir(), 'mastra-listing-'));
  const data = join(root, 'pgdata');
  const home = join(root, 'home');
  const socket = join(root, 'sock');
  const log = join(root, 'pg.log');
  const path = process.env.PATH;
  run('mkdir', ['-p', home, socket]);
  run('initdb', ['-D', data, '--auth=trust', '--username=factory']);
  run('pg_ctl', ['-D', data, '-w', '-t', '20', '-o', `-h 127.0.0.1 -p ${port} -k ${socket}`, '-l', log, 'start']);
  try {
    run('createdb', ['-h', '127.0.0.1', '-p', String(port), '-U', 'factory', 'scarlett_listing']);
    const env = bootEnv(path, home, `postgres://factory@127.0.0.1:${port}/scarlett_listing`);
    for (const key of Object.keys(process.env)) delete process.env[key];
    Object.assign(process.env, env);
    process.chdir(lab);

    const { mastra } = await import(pathToFileURL(join(lab, 'src/mastra/index.ts')).href);

    const sdk = pathToFileURL(join(lab, 'node_modules/@mastra/code-sdk/dist/tools/workflows/')).href;
    const { listAvailableToolsTool } = await import(`${sdk}list-available-tools.js`);
    const { listAvailableWorkflowsTool } = await import(`${sdk}list-available-workflows.js`);
    const { listAvailableClassifiersTool } = await import(`${sdk}list-available-classifiers.js`);

    const listing = {
      'list-available-tools': await listAvailableToolsTool.execute({}, { mastra }),
      'list-available-workflows': await listAvailableWorkflowsTool.execute({}, { mastra }),
      'list-available-classifiers': await listAvailableClassifiersTool.execute({}, { mastra }),
    };
    return `${JSON.stringify(listing, null, 2)}\n`;
  } finally {
    spawnSync('pg_ctl', ['-D', data, '-w', 'stop', '-m', 'fast'], { encoding: 'utf8' });
    rmSync(root, { recursive: true, force: true });
  }
}

const generated = await generate();
if (check) {
  if (readFileSync(outPath, 'utf8') !== generated) {
    console.error(`${outPath} drifted from the shipped app; regenerate with generate-mastra-listing.mjs --lab`);
    process.exit(1);
  }
} else {
  writeFileSync(outPath, generated);
}
process.exit(0);
