/**
 * Fully local Mastra entry for Mastra Factory (Scarlett).
 *
 * Single-user and local: `LocalFactoryAuth` signs in every request from this
 * machine as one local admin (no account, no sign-in screen), and the server
 * binds 127.0.0.1 so "from this machine" holds. PostgreSQL
 * and agent sandboxes run on this machine. Source control connects to GitHub
 * with your own access token (or a GitHub App) and to GitLab with an access token.
 *
 * `mastra build` requires the entry to export a `Mastra` instance named
 * `mastra` constructed by a literal `new Mastra(...)` in THIS file — which is
 * why the factory returns constructor args from `prepare()` instead of the
 * instance.
 */

import { execFileSync } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';

import { Mastra } from '@mastra/core/mastra';
import { createFactorySecretEncryption, LocalFactoryAuth, LocalFactorySandbox, MastraFactory } from '@mastra/factory';
import { GithubIntegration } from '@mastra/factory/integrations/github/integration';
import { GitLabIntegration } from '@mastra/factory/integrations/gitlab/integration';
import { PgFactoryStorage, PgVector } from '@mastra/pg';

function requiredEnv(name: string): string {
  const value = process.env[name]?.trim();
  if (!value) throw new Error(`${name} is required. See .env.example.`);
  return value;
}

/** `GITHUB_ACCESS_TOKEN`, else the token of the GitHub CLI login (`gh auth login`), else none. */
function githubAccessToken(): string | undefined {
  const configured = process.env.GITHUB_ACCESS_TOKEN?.trim();
  if (configured) return configured;
  try {
    return execFileSync('gh', ['auth', 'token'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim() || undefined;
  } catch {
    // Never log the error: its output could contain the token.
    console.warn(
      '[GitHub] Disabled: GITHUB_ACCESS_TOKEN is unset and `gh auth token` failed. Run `gh auth login` or set GITHUB_ACCESS_TOKEN, then restart.',
    );
    return undefined;
  }
}

function sourceControlIntegrations() {
  const integrations: (GithubIntegration | GitLabIntegration)[] = [];
  const githubAppKeys = [
    'GITHUB_APP_ID',
    'GITHUB_APP_PRIVATE_KEY',
    'GITHUB_APP_CLIENT_ID',
    'GITHUB_APP_CLIENT_SECRET',
    'GITHUB_APP_SLUG',
  ];

  if (githubAppKeys.some(key => process.env[key]?.trim())) {
    integrations.push(new GithubIntegration({
      appId: requiredEnv('GITHUB_APP_ID'),
      privateKey: requiredEnv('GITHUB_APP_PRIVATE_KEY'),
      clientId: requiredEnv('GITHUB_APP_CLIENT_ID'),
      clientSecret: requiredEnv('GITHUB_APP_CLIENT_SECRET'),
      slug: requiredEnv('GITHUB_APP_SLUG'),
      webhookSecret: process.env.GITHUB_APP_WEBHOOK_SECRET?.trim(),
    }));
  } else {
    // Token mode receives no webhooks: GitHub only sends App events with the
    // installation id Factory routes them by.
    const accessToken = githubAccessToken();
    if (accessToken) integrations.push(new GithubIntegration({ accessToken }));
  }

  const gitLabAccessToken = process.env.GITLAB_ACCESS_TOKEN?.trim();
  if (gitLabAccessToken) {
    integrations.push(new GitLabIntegration({
      accessToken: gitLabAccessToken,
      accessTokenType: process.env.GITLAB_ACCESS_TOKEN_TYPE === 'group' ? 'group' : 'personal',
      baseUrl: process.env.GITLAB_BASE_URL,
      webhookSecret: process.env.GITLAB_WEBHOOK_SECRET,
    }));
  }

  return integrations;
}

// TODO: drop the explicit sandbox once the `@mastra/factory` release that
// defaults it is `latest`. Until then `LocalFactorySandbox` needs its root and
// env spelled out. Only an allow-list of host variables reaches sandbox
// commands, so server secrets such as DATABASE_URL stay out of them.
const SANDBOX_ENV_KEYS = [
  'HOME',
  'USER',
  'LOGNAME',
  'SHELL',
  'TMPDIR',
  'LANG',
  'LC_ALL',
  'TERM',
  'TZ',
  'GIT_EXEC_PATH',
  'GIT_TEMPLATE_DIR',
  'SSL_CERT_FILE',
  'SSL_CERT_DIR',
];

// Sessions live under ~/src/isoloated so repositories that require an isolated
// persistent workspace there (velvet-ballistics AGENTS.md) accept them; each
// session gets its own directory, and its own TMPDIR inside it (outside the
// repository checkout) so concurrent sessions never share temp files or fall
// back to /tmp.
const SANDBOX_ROOT = join(homedir(), 'src', 'isoloated', 'scarlett');
const SANDBOX_HOST_ENV = Object.fromEntries(
  SANDBOX_ENV_KEYS.flatMap(key => (process.env[key] ? [[key, process.env[key]]] : [])),
);

function localSandbox(): LocalFactorySandbox {
  return new LocalFactorySandbox({
    root: SANDBOX_ROOT,
    env: ({ sessionId }) => {
      const tmpdir = join(SANDBOX_ROOT, sessionId, '.tmp');
      mkdirSync(tmpdir, { recursive: true });
      return { ...SANDBOX_HOST_ENV, TMPDIR: tmpdir };
    },
  });
}

const databaseUrl = requiredEnv('DATABASE_URL');

export const factory = new MastraFactory({
  configVersion: 'factory-self-hosted-v1',
  // Single local user: requests naming a loopback host are signed in.
  auth: new LocalFactoryAuth(),
  // Encrypts stored model-provider keys and integration secrets at rest.
  secretEncryption: createFactorySecretEncryption({
    primary: { id: 'v1', key: Buffer.from(requiredEnv('FACTORY_CREDENTIAL_ENCRYPTION_KEY'), 'base64') },
  }),
  storage: new PgFactoryStorage({ id: 'factory-storage', connectionString: databaseUrl }),
  vector: new PgVector({ id: 'factory-vectors', connectionString: databaseUrl }),
  integrations: sourceControlIntegrations(),
  // Runs agent commands on this machine as the server user, under SANDBOX_ROOT.
  sandbox: localSandbox(),
  // Commits and PRs carry no tool attribution (velvet-ballistics AGENTS.md).
  coAuthor: false,
  // Automated runs held at once across all projects.
  dispatcher: { maxInFlight: 8 },
  // Review phases run on Luna; planning and execution keep each project's (local) model.
  contextModels: { review: 'openai/gpt-6-luna' },
  publicUrl: process.env.MASTRACODE_PUBLIC_URL,
  // Signs OAuth `state` for integration connect flows; stable across restarts.
  stateSecret: requiredEnv('FACTORY_STATE_SECRET'),
});

const preparedArgs = await factory.prepare();

// Construct the server-owned Mastra HERE so the `new Mastra(...)` literal lives
// in the entry file (see module docs). `prepare()` returns the constructor args
// carrying the controller (via `agentControllers`), storage, and the assembled
// `server` config (middleware + apiRoutes + cors). Keep the worker-relevant
// properties explicit so deploy builds can statically detect the worker topology.
export const mastra = new Mastra({
  ...preparedArgs,
  // LocalFactoryAuth trusts loopback requests; never listen beyond this machine.
  server: { ...preparedArgs.server, host: '127.0.0.1' },
  storage: preparedArgs.storage,
  pubsub: preparedArgs.pubsub,
  workers: preparedArgs.workers,
  workflows: preparedArgs.workflows,
});

await factory.finalize();
