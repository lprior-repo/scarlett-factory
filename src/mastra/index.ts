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

function githubAccessToken(): string | undefined {
  const configured = process.env.GITHUB_ACCESS_TOKEN?.trim();
  if (configured) return configured;
  try {
    return execFileSync('gh', ['auth', 'token'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim() || undefined;
  } catch {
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
  auth: new LocalFactoryAuth(),
  secretEncryption: createFactorySecretEncryption({
    primary: { id: 'v1', key: Buffer.from(requiredEnv('FACTORY_CREDENTIAL_ENCRYPTION_KEY'), 'base64') },
  }),
  storage: new PgFactoryStorage({ id: 'factory-storage', connectionString: databaseUrl }),
  vector: new PgVector({ id: 'factory-vectors', connectionString: databaseUrl }),
  integrations: sourceControlIntegrations(),
  sandbox: localSandbox(),
  coAuthor: false,
  dispatcher: { maxInFlight: 8 },
  contextModels: { review: 'openai/gpt-6-luna' },
  publicUrl: process.env.MASTRACODE_PUBLIC_URL,
  stateSecret: requiredEnv('FACTORY_STATE_SECRET'),
});

const preparedArgs = await factory.prepare();

export const mastra = new Mastra({
  ...preparedArgs,
  server: { ...preparedArgs.server, host: '127.0.0.1' },
  storage: preparedArgs.storage,
  pubsub: preparedArgs.pubsub,
  workers: preparedArgs.workers,
  workflows: preparedArgs.workflows,
});

await factory.finalize();
