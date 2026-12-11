// Records the original OAuth refresh exchanges (code-sdk `auth/providers/*.js` `refreshToken`) with
// a stubbed `fetch` and clock, writing one fixture per case: the upstream request the original
// sent, the canned upstream response, and the credential the original produced or the error it threw.
// Usage: node oauth-refresh-record.mjs LAB_DIR OUTPUT_DIR
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const [labDir, outputDir] = process.argv.slice(2);
if (!labDir || !outputDir) {
  console.error("usage: node oauth-refresh-record.mjs LAB_DIR OUTPUT_DIR");
  process.exit(2);
}
const providersDir = join(labDir, "node_modules/@mastra/code-sdk/dist/auth/providers");
const NOW = 1_800_000_000_000;
const realFetch = globalThis.fetch;
const realDateNow = Date.now;
Date.now = () => NOW;
console.error = () => {};

const b64url = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
const jwt = (payload) => `${b64url({ alg: "none" })}.${b64url(payload)}.sig`;

let current = null;
globalThis.fetch = async (url, init = {}) => {
  const headers = Object.fromEntries(new Headers(init.headers ?? {}).entries());
  const body = typeof init.body === "string" ? init.body : init.body == null ? null : String(init.body);
  current.upstream = { url: String(url), method: init.method ?? "GET", headers, body };
  const { status, statusText, json, raw } = current.reply;
  const text = raw ?? JSON.stringify(json);
  return new Response(text, { status, statusText: statusText ?? "", headers: { "content-type": "application/json" } });
};

async function record(fixtures, name, provider, { credential, reply, call, timeoutMs = null }) {
  current = { reply, upstream: null };
  let outcome;
  try {
    outcome = { ok: true, value: await call() };
  } catch (error) {
    outcome = { ok: false, error: String(error?.message ?? error) };
  }
  fixtures.push({
    name,
    provider,
    nowMs: NOW,
    credential,
    upstream: current.upstream,
    response: { status: reply.status ?? 200, statusText: reply.statusText ?? "", body: reply.json ?? null, raw: reply.raw ?? null },
    timeoutMs,
    outcome,
  });
}

const cases = [];
const oauth = async (file) => import(pathToFileURL(join(providersDir, file)).href);

// OpenAI Codex: refreshOpenAICodexToken(refresh, previousAccountId, previousEmail).
{
  const { openaiCodexOAuthProvider } = await oauth("openai-codex.js");
  const idToken = jwt({ email: "codex@example.test", "https://api.openai.com/auth": { chatgpt_account_id: "acct-from-id-token" } });
  const accessJwt = jwt({ chatgpt_account_id: "acct-from-access" });
  const call = (c) => () => openaiCodexOAuthProvider.refreshToken(c);
  cases.push(["openai-success-id-token", "openai", {
    credential: { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev", email: "prev@example.test" },
    reply: { status: 200, json: { access_token: "at-new", refresh_token: "rt-new", expires_in: 3600, id_token: idToken } },
    call: call({ type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev", email: "prev@example.test" }),
  }]);
  cases.push(["openai-success-access-claim-fallback", "openai", {
    credential: { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" },
    reply: { status: 200, json: { access_token: accessJwt, refresh_token: "rt-new", expires_in: 1800 } },
    call: call({ type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" }),
  }]);
  cases.push(["openai-success-previous-account", "openai", {
    credential: { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" },
    reply: { status: 200, json: { access_token: "opaque-access", refresh_token: "rt-new" } },
    call: call({ type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" }),
  }]);
  cases.push(["openai-no-account-id", "openai", {
    credential: { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1 },
    reply: { status: 200, json: { access_token: "opaque-access", refresh_token: "rt-new" } },
    call: call({ type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1 }),
  }]);
  cases.push(["openai-upstream-401", "openai", {
    credential: { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" },
    reply: { status: 401, json: { error: "invalid_grant" } },
    call: call({ type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" }),
  }]);
  cases.push(["openai-missing-refresh-token", "openai", {
    credential: { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" },
    reply: { status: 200, json: { access_token: "opaque-access" } },
    call: call({ type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, accountId: "acct-prev" }),
  }]);
}

// Anthropic: refreshAnthropicToken(refresh), JSON body, 15 s timeout, expires minus 5 minutes.
{
  const { anthropicOAuthProvider } = await oauth("anthropic.js");
  const call = (c) => () => anthropicOAuthProvider.refreshToken(c);
  const credential = { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1 };
  cases.push(["anthropic-success", "anthropic", {
    credential,
    reply: { status: 200, json: { access_token: "at-new", refresh_token: "rt-new", expires_in: 3600 } },
    call: call(credential),
    timeoutMs: 15000,
  }]);
  cases.push(["anthropic-upstream-400", "anthropic", {
    credential,
    reply: { status: 400, json: { error: "invalid_grant" } },
    call: call(credential),
    timeoutMs: 15000,
  }]);
  cases.push(["anthropic-missing-expires-in", "anthropic", {
    credential,
    reply: { status: 200, json: { access_token: "at-new", refresh_token: "rt-new" } },
    call: call(credential),
    timeoutMs: 15000,
  }]);
}

// GitHub Copilot: refreshGitHubCopilotToken(refresh, enterpriseUrl): GET copilot token endpoint.
{
  const { githubCopilotOAuthProvider } = await oauth("github-copilot.js");
  const call = (c) => () => githubCopilotOAuthProvider.refreshToken(c);
  const credential = { type: "oauth", access: "old", refresh: "gho_old", expires: NOW - 1 };
  const enterprise = { type: "oauth", access: "old", refresh: "gho_old", expires: NOW - 1, enterpriseUrl: "ghe.example.test" };
  cases.push(["copilot-success", "github-copilot", {
    credential,
    reply: { status: 200, json: { token: "tid=1;exp=9999;proxy-ep=proxy.example.test", expires_at: 1_800_003_600 } },
    call: call(credential),
  }]);
  cases.push(["copilot-enterprise-success", "github-copilot", {
    credential: enterprise,
    reply: { status: 200, json: { token: "tid=2;exp=9999", expires_at: 1_800_003_600 } },
    call: call(enterprise),
  }]);
  cases.push(["copilot-upstream-401", "github-copilot", {
    credential,
    reply: { status: 401, statusText: "Unauthorized", json: { message: "Bad credentials" } },
    call: call(credential),
  }]);
  cases.push(["copilot-invalid-fields", "github-copilot", {
    credential,
    reply: { status: 200, json: { token: "tid=3", expires_at: "soon" } },
    call: call(credential),
  }]);
}

// xAI: refreshXAIToken(refresh, undefined, previousIdToken): form POST, 30 s timeout, 5 minute skew.
{
  const { xaiOAuthProvider } = await oauth("xai.js");
  const call = (c) => () => xaiOAuthProvider.refreshToken(c);
  const credential = { type: "oauth", access: "old", refresh: "rt-old", expires: NOW - 1, idToken: "id-prev" };
  cases.push(["xai-success", "xai", {
    credential,
    reply: { status: 200, json: { access_token: "at-new", refresh_token: "rt-new", expires_in: 3600, id_token: "id-new" } },
    call: call(credential),
    timeoutMs: 30000,
  }]);
  cases.push(["xai-success-keeps-refresh-and-id-token", "xai", {
    credential,
    reply: { status: 200, json: { access_token: "at-new", expires_in: 0 } },
    call: call(credential),
    timeoutMs: 30000,
  }]);
  cases.push(["xai-upstream-400", "xai", {
    credential,
    reply: { status: 400, json: { error: "invalid_grant" } },
    call: call(credential),
    timeoutMs: 30000,
  }]);
  cases.push(["xai-missing-access-token", "xai", {
    credential,
    reply: { status: 200, json: { refresh_token: "rt-new", expires_in: 3600 } },
    call: call(credential),
    timeoutMs: 30000,
  }]);
}

// Further OpenAI Codex scenarios: account id and email come from the access or id-token claims.
{
  const { openaiCodexOAuthProvider } = await oauth("openai-codex.js");
  const call = (c) => () => openaiCodexOAuthProvider.refreshToken(c);
  const credential = { type: "oauth", access: "old", refresh: "rt_old", expires: NOW - 1, accountId: "acct_prev", email: "prev@example.com" };
  const accessWithAccount = jwt({ exp: 1, "https://api.openai.com/auth": { chatgpt_account_id: "acct_from_access" } });
  const idWithAccount = jwt({ email: "id@example.com", "https://api.openai.com/auth": { chatgpt_account_id: "acct_from_id" } });
  const accessWithEmail = jwt({ "https://api.openai.com/auth": { chatgpt_account_id: "acct_access_email", email: "claim@example.com" } });
  const accessPlain = jwt({ exp: 1, sub: "u" });
  cases.push(["openai-codex-success-access-claim", "openai", {
    credential, reply: { status: 200, json: { access_token: accessWithAccount, refresh_token: "rt_new", expires_in: 7200 } }, call: call(credential),
  }]);
  cases.push(["openai-codex-success-id-token-wins", "openai", {
    credential, reply: { status: 200, json: { access_token: accessWithAccount, refresh_token: "rt_new", expires_in: 60, id_token: idWithAccount } }, call: call(credential),
  }]);
  cases.push(["openai-codex-fallback-previous-account", "openai", {
    credential, reply: { status: 200, json: { access_token: accessPlain, refresh_token: "rt_new" } }, call: call(credential),
  }]);
  cases.push(["openai-codex-email-from-access-claim", "openai", {
    credential: { ...credential, email: undefined }, reply: { status: 200, json: { access_token: accessWithEmail, refresh_token: "rt_new" } }, call: call({ ...credential, email: undefined }),
  }]);
  const noAccount = { type: "oauth", access: "old", refresh: "rt_old", expires: NOW - 1 };
  cases.push(["openai-codex-no-account-id", "openai", {
    credential: noAccount, reply: { status: 200, json: { access_token: accessPlain, refresh_token: "rt_new" } }, call: call(noAccount),
  }]);
  cases.push(["openai-codex-http-failure", "openai", {
    credential, reply: { status: 400, json: { error: "invalid_grant" } }, call: call(credential),
  }]);
  cases.push(["openai-codex-missing-refresh-in-body", "openai", {
    credential, reply: { status: 200, json: { access_token: accessWithAccount } }, call: call(credential),
  }]);
}

// Further Anthropic scenarios.
{
  const { anthropicOAuthProvider } = await oauth("anthropic.js");
  const call = (c) => () => anthropicOAuthProvider.refreshToken(c);
  const credential = { type: "oauth", access: "old", refresh: "ant_rt_old", expires: NOW - 1 };
  cases.push(["anthropic-ported-success", "anthropic", {
    credential, reply: { status: 200, json: { access_token: "ant_at_new", refresh_token: "ant_rt_new", expires_in: 28800 } }, call: call(credential), timeoutMs: 15000,
  }]);
  cases.push(["anthropic-http-failure", "anthropic", {
    credential, reply: { status: 401, json: { error: "unauthorized" } }, call: call(credential), timeoutMs: 15000,
  }]);
}

// Further GitHub Copilot scenarios.
{
  const { githubCopilotOAuthProvider } = await oauth("github-copilot.js");
  const call = (c) => () => githubCopilotOAuthProvider.refreshToken(c);
  const credential = { type: "oauth", access: "old", refresh: "gho_token", expires: NOW - 1 };
  const enterprise = { ...credential, enterpriseUrl: "company.ghe.com" };
  cases.push(["github-copilot-ported-success", "github-copilot", {
    credential, reply: { status: 200, json: { token: "tid=copilot", expires_at: 1_800_003_600 } }, call: call(credential),
  }]);
  cases.push(["github-copilot-ported-enterprise", "github-copilot", {
    credential: enterprise, reply: { status: 200, json: { token: "tid=ent", expires_at: 1_800_007_200 } }, call: call(enterprise),
  }]);
  cases.push(["github-copilot-ported-http-failure", "github-copilot", {
    credential, reply: { status: 401, statusText: "Unauthorized", json: { message: "Bad credentials" } }, call: call(credential),
  }]);
  cases.push(["github-copilot-invalid-body", "github-copilot", {
    credential, reply: { status: 200, raw: "null" }, call: call(credential),
  }]);
  cases.push(["github-copilot-missing-fields", "github-copilot", {
    credential, reply: { status: 200, json: { token: "tid=x" } }, call: call(credential),
  }]);
}

// Further xAI scenarios.
{
  const { xaiOAuthProvider } = await oauth("xai.js");
  const call = (c) => () => xaiOAuthProvider.refreshToken(c);
  const credential = { type: "oauth", access: "old", refresh: "xai_rt_old", expires: NOW - 1, idToken: "id_old" };
  cases.push(["xai-success-rotates", "xai", {
    credential, reply: { status: 200, json: { access_token: "xai_at_new", refresh_token: "xai_rt_new", expires_in: 1200, id_token: "id_new" } }, call: call(credential), timeoutMs: 30000,
  }]);
  cases.push(["xai-success-keeps-refresh-and-id", "xai", {
    credential, reply: { status: 200, json: { access_token: "xai_at_new" } }, call: call(credential), timeoutMs: 30000,
  }]);
  const noId = { type: "oauth", access: "old", refresh: "xai_rt_old", expires: NOW - 1 };
  cases.push(["xai-default-expiry", "xai", {
    credential: noId, reply: { status: 200, json: { access_token: "xai_at_new", expires_in: 0 } }, call: call(noId), timeoutMs: 30000,
  }]);
  cases.push(["xai-http-failure", "xai", {
    credential: noId, reply: { status: 400, json: { error: "invalid_grant" } }, call: call(noId), timeoutMs: 30000,
  }]);
  cases.push(["xai-missing-access", "xai", {
    credential: noId, reply: { status: 200, json: { refresh_token: "xai_rt_new" } }, call: call(noId), timeoutMs: 30000,
  }]);
}


mkdirSync(outputDir, { recursive: true });
const fixtures = [];
for (const [name, provider, spec] of cases) {
  await record(fixtures, name, provider, spec);
}
for (const fixture of fixtures) {
  writeFileSync(join(outputDir, `${fixture.name}.json`), JSON.stringify(fixture, null, 2) + "\n");
}
Date.now = realDateNow;
globalThis.fetch = realFetch;
process.stdout.write(`${fixtures.length} fixtures\n`);
