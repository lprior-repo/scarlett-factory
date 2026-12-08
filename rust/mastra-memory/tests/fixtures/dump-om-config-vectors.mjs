// Golden vectors for the OM config routes (`GET /web/config/om`, `PUT /web/config/om/:role/model`,
// `PUT /web/config/om/thresholds`, `PUT /web/config/om/observe-attachments`), executed from the shipped
// @mastra/factory dist. Each case runs the real `ConfigRoutes` handler with stub dependencies and records
// the response (or the thrown error), every storage patch, and the stored record afterwards.
//   node rust/mastra-memory/tests/fixtures/dump-om-config-vectors.mjs <dist routes/config.js> [code-sdk dist/auth/storage.js] > om-config-vectors.json
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createRequire } from "node:module";
import { pathToFileURL } from "node:url";

const configPath = process.argv[2];
if (!configPath) throw new Error("usage: node dump-om-config-vectors.mjs <dist routes/config.js>");

// Isolate the process: no stored gateway key, no DEFAULT_OM_MODEL_ID override, a fresh HOME.
process.env.HOME = mkdtempSync(join(tmpdir(), "om-config-home-"));
delete process.env.MASTRA_GATEWAY_API_KEY;
delete process.env.DEFAULT_OM_MODEL_ID;
delete process.env.GOOGLE_GENERATIVE_AI_API_KEY;

const { ConfigRoutes } = await import(pathToFileURL(configPath).href);
const storagePath = process.argv[3] ?? "/home/lewis/src/Scarlett/node_modules/@mastra/code-sdk/dist/auth/storage.js";
const { AuthStorage } = await import(pathToFileURL(storagePath).href);

const google = { id: "google/gemini-x", provider: "google", modelName: "gemini-x", hasApiKey: true };
const anthropic = { id: "anthropic/claude-x", provider: "anthropic", modelName: "claude-x", hasApiKey: true };
const gatewayKey = { id: "mastra/openai/gpt-x", provider: "mastra", modelName: "openai/gpt-x", hasApiKey: true };
const openai = { id: "openai/gpt-x", provider: "openai", modelName: "gpt-x", hasApiKey: true };
const oauth = { type: "oauth", access: "a", refresh: "r", expires: 4102444800000 };

// `record` is the stored camelCase row (absent = no row). `store` controls the memory-settings storage.
// `session` is the live session's model (undefined = no live session). `threw` marks a body that fails to parse.
const CASES = [
  { name: "get_defaults_no_providers", method: "GET", query: {}, catalog: [] },
  { name: "get_default_google_key", method: "GET", query: {}, catalog: [google] },
  { name: "get_stored_explicit_available", method: "GET", query: {}, catalog: [anthropic],
    record: { observerModelId: "anthropic/claude-x", reflectorModelId: null, observationThreshold: 5000, reflectionThreshold: 9000, observeAttachments: true } },
  { name: "get_stored_mastra_gateway", method: "GET", query: {}, catalog: [gatewayKey],
    record: { observerModelId: "mastra/openai/gpt-x", reflectorModelId: "mastra/openai/gpt-x", observationThreshold: null, reflectionThreshold: null, observeAttachments: false } },
  { name: "get_threshold_clamped_to_min", method: "GET", query: {}, catalog: [],
    record: { observerModelId: null, reflectorModelId: null, observationThreshold: 1500, reflectionThreshold: 2500, observeAttachments: null } },
  { name: "get_auto_resolves_from_session_model", method: "GET", query: { sessionId: "s1" }, catalog: [openai], session: "anthropic/claude-x" },
  { name: "get_session_missing_uses_default", method: "GET", query: { sessionId: "s1" }, catalog: [] },
  { name: "get_google_key_wins_over_session", method: "GET", query: { sessionId: "s1" }, catalog: [google], session: "openai/gpt-x" },
  { name: "get_thread_without_session_rejected", method: "GET", query: { threadId: "t1" }, catalog: [] },
  { name: "get_factory_fallback_default_model", method: "GET", query: { factoryId: "p1" }, catalog: [], factoryDefault: "openai/gpt-x" },
  { name: "get_mode_default_fallback", method: "GET", query: {}, catalog: [], modes: [{ defaultModelId: "openai/gpt-x" }] },
  { name: "get_prototype_key_provider_quirk", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "constructor/x" },
  { name: "get_store_unavailable", method: "GET", query: {}, catalog: [], store: "absent" },
  { name: "get_store_ensure_fails", method: "GET", query: {}, catalog: [], store: "ensureFails" },
  { name: "put_role_unknown", method: "PUT", path: "model", params: { role: "planner" }, body: { modelId: "x" } },
  { name: "put_model_invalid_json", method: "PUT", path: "model", params: { role: "observer" }, threw: true },
  { name: "put_model_null_body_throws", method: "PUT", path: "model", params: { role: "observer" }, body: null },
  { name: "put_model_missing", method: "PUT", path: "model", params: { role: "observer" }, body: {} },
  { name: "put_model_blank_trimmed_missing", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "   " } },
  { name: "put_model_non_string_missing", method: "PUT", path: "model", params: { role: "reflector" }, body: { modelId: 7 } },
  { name: "put_model_auto_stores_null", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: " auto " }, catalog: [google] },
  { name: "put_model_explicit_trimmed", method: "PUT", path: "model", params: { role: "reflector" }, body: { modelId: "  anthropic/claude-x  " }, catalog: [anthropic] },
  { name: "put_model_session_live_source", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "openai/gpt-x", sessionId: "s1" }, catalog: [openai], session: "openai/gpt-x" },
  { name: "put_model_thread_without_session", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "openai/gpt-x", threadId: "t1" } },
  { name: "put_model_factory_user_row", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "openai/gpt-x", factoryId: "p1" }, catalog: [openai] },
  { name: "put_model_patch_fails", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "openai/gpt-x" }, store: "patchFails" },
  { name: "put_model_store_unavailable", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "openai/gpt-x" }, store: "absent" },
  { name: "thresholds_neither", method: "PUT", path: "thresholds", body: {} },
  { name: "thresholds_non_positive_and_string", method: "PUT", path: "thresholds", body: { observationThreshold: 0, reflectionThreshold: "3000" } },
  { name: "thresholds_observation_too_low", method: "PUT", path: "thresholds", body: { observationThreshold: 2000 } },
  { name: "thresholds_observation_rounds_below_min", method: "PUT", path: "thresholds", body: { observationThreshold: 2000.4 } },
  { name: "thresholds_observation_rounds_to_min", method: "PUT", path: "thresholds", body: { observationThreshold: 2000.5 } },
  { name: "thresholds_both_rounded", method: "PUT", path: "thresholds", body: { observationThreshold: 37000.6, reflectionThreshold: 1500.4 } },
  { name: "thresholds_reflection_only", method: "PUT", path: "thresholds", body: { reflectionThreshold: 12000 }, record: { observerModelId: null, reflectorModelId: null, observationThreshold: 6000, reflectionThreshold: null, observeAttachments: null } },
  { name: "thresholds_invalid_json", method: "PUT", path: "thresholds", threw: true },
  { name: "thresholds_null_body_throws", method: "PUT", path: "thresholds", body: null },
  { name: "thresholds_patch_fails", method: "PUT", path: "thresholds", body: { observationThreshold: 5000 }, store: "patchFails" },
  { name: "attachments_auto", method: "PUT", path: "observe-attachments", body: { value: "auto" } },
  { name: "attachments_true", method: "PUT", path: "observe-attachments", body: { value: true } },
  { name: "attachments_false_factory", method: "PUT", path: "observe-attachments", body: { value: false, factoryId: "p1" } },
  { name: "attachments_invalid_string", method: "PUT", path: "observe-attachments", body: { value: "on" } },
  { name: "attachments_missing_value", method: "PUT", path: "observe-attachments", body: {} },
  { name: "attachments_invalid_json", method: "PUT", path: "observe-attachments", threw: true },
  { name: "attachments_null_body_throws", method: "PUT", path: "observe-attachments", body: null },
  { name: "attachments_store_unavailable", method: "PUT", path: "observe-attachments", body: { value: true }, store: "absent" },
  { name: "get_oauth_openai_codex_counts_as_openai", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "openai/gpt-x", auth: { "openai-codex": oauth } },
  { name: "get_bare_openai_oauth_not_counted", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "openai/gpt-x", auth: { openai: oauth } },
  { name: "get_stored_openai_key_counts_by_provider", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "openai/gpt-x", auth: { "apikey:openai": { type: "api_key", key: "sk-o" } } },
  { name: "get_stored_anthropic_key_counts", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "anthropic/claude-x", auth: { "apikey:anthropic": { type: "api_key", key: "sk-a" } } },
  { name: "get_empty_stored_deepseek_key_not_counted", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "deepseek/x", auth: { "apikey:deepseek": { type: "api_key", key: "" } } },
  { name: "get_whitespace_stored_cerebras_key_counts", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "cerebras/x", auth: { "apikey:cerebras": { type: "api_key", key: "   " } } },
  { name: "get_direct_google_key_counts", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "google/gemini-x", auth: { google: { type: "api_key", key: "g" } } },
  { name: "get_blank_direct_cerebras_key_not_counted", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "cerebras/x", auth: { cerebras: { type: "api_key", key: "   " } } },
  { name: "get_kimi_oauth_counts_as_kimi_plan", method: "GET", query: { sessionId: "s1" }, catalog: [{ id: "kimi-code-plan-cn/kimi-k", provider: "kimi-code-plan-cn", modelName: "kimi-k", hasApiKey: false }], session: "kimi-code-plan-cn/kimi-k", auth: { "kimi-for-coding": oauth } },
  { name: "get_mastra_gateway_oauth_with_catalog_model", method: "GET", query: { sessionId: "s1" }, catalog: [gatewayKey], session: "mastra/openai/gpt-x", auth: { "mastra-gateway": oauth } },
  { name: "get_mastra_gateway_oauth_without_catalog_model", method: "GET", query: { sessionId: "s1" }, catalog: [], session: "mastra/openai/gpt-x", auth: { "mastra-gateway": oauth } },
  { name: "get_mastra_gateway_oauth_via_mastra_catalog_no_key", method: "GET", query: { sessionId: "s1" }, catalog: [{ id: "mastra/openai/gpt-x", provider: "mastra", modelName: "openai/gpt-x", hasApiKey: false }], session: "mastra/openai/gpt-x", auth: { "mastra-gateway": oauth } },
  { name: "get_mastra_catalog_no_key_no_oauth_unavailable", method: "GET", query: { sessionId: "s1" }, catalog: [{ id: "mastra/openai/gpt-x", provider: "mastra", modelName: "openai/gpt-x", hasApiKey: false }], session: "mastra/openai/gpt-x", auth: {} },
  { name: "put_model_explicit_with_stored_key", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "anthropic/claude-x" }, catalog: [], auth: { "apikey:anthropic": { type: "api_key", key: "sk-a" } } },
  { name: "tenant_get_settings_available_from_user_oauth", method: "GET", query: {}, catalog: [], record: { observerModelId: "anthropic/claude-x", reflectorModelId: null, observationThreshold: null, reflectionThreshold: null, observeAttachments: null }, tenant: { orgId: "org1", userId: "u1" }, credentials: [{ scope: "user", provider: "anthropic", credential: { type: "oauth", access: "a", refresh: "r", expires: 9999999999999 } }] },
  { name: "tenant_get_no_tenant_rows_no_providers", method: "GET", query: {}, catalog: [], tenant: { orgId: "org1", userId: "u1" }, credentials: [] },
  { name: "tenant_get_personal_account_no_org", method: "GET", query: {}, catalog: [], record: { observerModelId: "openai/gpt-x", reflectorModelId: null, observationThreshold: null, reflectionThreshold: null, observeAttachments: null }, tenant: { userId: "u1" }, credentials: [{ scope: "user", provider: "openai-codex", credential: { type: "api_key", key: "sk-o" } }] },
  { name: "tenant_get_blank_user_key_does_not_grant", method: "GET", query: {}, catalog: [], record: { observerModelId: "openai/gpt-x", reflectorModelId: null, observationThreshold: null, reflectionThreshold: null, observeAttachments: null }, tenant: { orgId: "org1", userId: "u1" }, credentials: [{ scope: "org", provider: "openai-codex", credential: { type: "api_key", key: "sk-org" } }, { scope: "user", provider: "openai-codex", credential: { type: "api_key", key: "   " } }] },
  { name: "tenant_get_org_row_ignored_in_personal_settings", method: "GET", query: {}, catalog: [], record: { observerModelId: "anthropic/claude-x", reflectorModelId: null, observationThreshold: null, reflectionThreshold: null, observeAttachments: null }, tenant: { orgId: "org1", userId: "u1" }, credentials: [{ scope: "org", provider: "anthropic", credential: { type: "api_key", key: "sk-a" } }] },
  { name: "tenant_get_deployment_provider_needs_key_and_operator", method: "GET", query: {}, catalog: [{ id: "amazon-bedrock/m", provider: "amazon-bedrock", modelName: "m", hasApiKey: true }], record: { observerModelId: "amazon-bedrock/m", reflectorModelId: null, observationThreshold: null, reflectionThreshold: null, observeAttachments: null }, tenant: { orgId: "org1", userId: "u1" }, credentials: [], deploymentProviders: ["amazon-bedrock"] },
  { name: "tenant_get_deployment_provider_without_operator", method: "GET", query: {}, catalog: [{ id: "amazon-bedrock/m", provider: "amazon-bedrock", modelName: "m", hasApiKey: true }], record: { observerModelId: "amazon-bedrock/m", reflectorModelId: null, observationThreshold: null, reflectionThreshold: null, observeAttachments: null }, tenant: { orgId: "org1", userId: "u1" }, credentials: [], deploymentProviders: [] },
  { name: "tenant_put_model_explicit_with_user_key", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "openai/gpt-x" }, catalog: [], tenant: { orgId: "org1", userId: "u1" }, credentials: [{ scope: "user", provider: "openai-codex", credential: { type: "api_key", key: "sk-o" } }] },
  { name: "tenant_put_model_explicit_without_tenant_key", method: "PUT", path: "model", params: { role: "observer" }, body: { modelId: "openai/gpt-x" }, catalog: [], tenant: { orgId: "org1", userId: "u1" }, credentials: [] },
  { name: "tenant_auth_enabled_no_tenant_is_unauthorized", method: "GET", query: {}, catalog: [], authEnabled: true, auth: {} },
];

const routePath = { model: "/web/config/om/:role/model", thresholds: "/web/config/om/thresholds", "observe-attachments": "/web/config/om/observe-attachments" };

async function runCase(c) {
  const patches = [];
  const state = { rec: c.record === undefined ? undefined : { ...c.record } };
  const memorySettings =
    c.store === "absent"
      ? undefined
      : {
          ensureReady: async () => {
            if (c.store === "ensureFails") throw new Error("storage not ready");
          },
          get: async () => state.rec,
          patch: async ({ patch }) => {
            if (c.store === "patchFails") throw new Error("write failed");
            patches.push(patch);
            state.rec = { ...(state.rec ?? {}), ...patch };
          },
        };
  const authDir = mkdtempSync(join(tmpdir(), "om-config-auth-"));
  const authPath = join(authDir, "auth.json");
  writeFileSync(authPath, JSON.stringify(c.auth ?? {}));
  const authStorage = new AuthStorage(authPath);
  const deps = {
    controller: {
      listAvailableModels: async () => c.catalog ?? [],
      getSession: async () => (c.session === undefined ? undefined : { model: { get: () => c.session } }),
      listModes: () => c.modes ?? [],
    },
    modelCredentials: {
      ensureReady: async () => {},
      listCredentials: async (orgId, userId) => c.credentials ?? [],
    },
    auth: { ensureUser: async () => {}, tenant: () => c.tenant, enabled: () => c.authEnabled === true || c.tenant !== undefined },
    memorySettings,
    deploymentProviders: new Set(c.deploymentProviders ?? []),
    factoryProjects: {
      ensureReady: async () => {},
      get: async () => undefined,
      getById: async () => (c.factoryDefault === undefined ? undefined : { defaultModelId: c.factoryDefault }),
    },
  };
  const routes = new ConfigRoutes({ ...deps, authStorage }).routes();
  const path = c.method === "GET" ? "/web/config/om" : routePath[c.path];
  const route = routes.find((r) => r.method === c.method && r.path === path);
  const ctx = {
    req: {
      query: (k) => c.query?.[k],
      param: (k) => c.params?.[k],
      json: async () => {
        if (c.threw) throw new SyntaxError("Unexpected token");
        return c.body;
      },
    },
    json: (obj, status = 200) => ({ status, body: obj }),
  };
  let output;
  try {
    output = await route.handler(ctx);
  } catch (error) {
    output = { threw: error instanceof Error ? error.constructor.name : "Error" };
  }
  const input = { catalog: c.catalog, session: c.session, record: c.record, store: c.store, factoryDefault: c.factoryDefault, modes: c.modes, body: c.body, threw: c.threw, authEnabled: c.authEnabled === true, tenant: c.tenant, tenantCredentials: c.credentials, deploymentProviders: c.deploymentProviders, gatewayModels: c.gatewayModels, ...(c.auth === undefined ? {} : { auth: c.auth }) };
  return { name: c.name, method: c.method, path, query: c.query ?? {}, params: c.params ?? {}, input, output, patches, record: state.rec ?? null };
}

const cases = [];
for (const c of CASES) cases.push(await runCase(c));
process.stdout.write(JSON.stringify({ cases }, null, 2) + "\n");
