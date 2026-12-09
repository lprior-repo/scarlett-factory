import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const dist = process.env.FACTORY_DIST;
if (!dist) throw new Error("FACTORY_DIST must point to @mastra/factory/dist");

const { runErrorCard } = await import(pathToFileURL(resolve(dist, "integrations/slack/run-error-card.js")).href);
const { describeRunError } = await import(pathToFileURL(resolve(dist, "packages/_internals/factory-contract/dist/index.js")).href);
const { providerRequestId } = await import(pathToFileURL(resolve(dist, "../../core/dist/error/index.js")).href);
const { runCredential } = await import(pathToFileURL(resolve(dist, "session/reply-credential-processor.js")).href);
const { setCredentialStoreProvider } = await import(pathToFileURL(resolve(dist, "../../code-sdk/dist/agents/credential-resolver.js")).href);

const cases = [
  {
    name: "auth_with_encoded_settings_and_session_links",
    error: { name: "ProviderAuthRequiredError", message: "Sign in to continue.", modelId: "anthropic/claude-sonnet-4", requestId: " req_auth " },
    origin: " https://factory.example.test/// ",
    target: { factoryProjectId: "fac/1 x?", sessionUrl: "https://factory.example.test/session/1" },
    sessionModelId: "anthropic/claude-sonnet-4",
    userId: "user_1",
    credentialType: "api_key"
  },
  {
    name: "memory_model_credential_uses_suffix_match",
    error: { name: "ProviderAuthRequiredError", message: "Observational memory observer summarizer failed: Sign in to continue.", modelId: "claude-sonnet-4", requestId: "req_memory" },
    origin: "https://factory.example.test",
    target: { factoryProjectId: "fac_memory", sessionUrl: "https://factory.example.test/session/memory" },
    sessionModelId: "anthropic/claude-sonnet-4",
    userId: "user_1",
    credentialType: "api_key"
  },
  {
    name: "continue_button_precedes_open_session_fallback",
    error: { message: "The request timed out.", modelId: "openai/gpt-5", requestId: "req_timeout" },
    origin: "https://factory.example.test",
    target: { factoryProjectId: null, sessionUrl: "https://factory.example.test/session/timeout" }
  },
  {
    name: "model_recovery_uses_change_model_link",
    error: { message: "Maximum context length exceeded.", modelId: "openai/gpt-5" },
    origin: "https://factory.example.test",
    target: { factoryProjectId: "fac_context", sessionUrl: "https://factory.example.test/session/context" }
  },
  {
    name: "continue_without_available_links",
    error: { message: "Service temporarily unavailable.", modelId: "openai/gpt-5" },
    origin: null,
    target: { factoryProjectId: "fac_unconfigured", sessionUrl: null }
  },
  {
    name: "unknown_error_keeps_request_fact_without_actions",
    error: { message: "Unexpected failure.", requestId: "req_only" },
    origin: "https://factory.example.test",
    target: null
  },
  {
    name: "empty_target_urls_refuse_links",
    error: { name: "ProviderAuthRequiredError", message: "Sign in to continue.", modelId: "anthropic/claude-sonnet-4" },
    origin: "https://factory.example.test",
    target: { factoryProjectId: "", sessionUrl: "" },
    sessionModelId: "anthropic/claude-sonnet-4",
    userId: "user_1",
    credentialType: "api_key"
  },
  {
    name: "different_session_model_suppresses_credential_line",
    error: { name: "ProviderAuthRequiredError", message: "Sign in to continue.", modelId: "openai/gpt-5", requestId: "req_mismatch" },
    origin: "https://factory.example.test",
    target: { factoryProjectId: "fac_mismatch", sessionUrl: "https://factory.example.test/session/mismatch" },
    sessionModelId: "anthropic/claude-sonnet-4",
    userId: "user_1",
    credentialType: "api_key"
  },
  {
    name: "credentials_link_without_model_fact",
    error: { name: "ProviderAuthRequiredError", message: "Sign in to continue.", requestId: "req_request_only" },
    origin: "https://factory.example.test",
    target: { factoryProjectId: "fac_request", sessionUrl: null }
  }
];

let currentCase;
setCredentialStoreProvider(() => ({
  get: () => currentCase?.credentialType ? { type: currentCase.credentialType } : undefined
}));

function requestContextFor(testCase) {
  if (!testCase.sessionModelId && !testCase.userId) return undefined;
  return {
    get(key) {
      if (key === "controller" && testCase.sessionModelId) return { session: { modelId: testCase.sessionModelId } };
      if (key === "user" && testCase.userId) return { id: testCase.userId };
      return undefined;
    }
  };
}

function nativeInputFor(testCase, error, context) {
  const description = describeRunError(error);
  const slash = testCase.sessionModelId?.indexOf("/") ?? -1;
  const resolvedCredential = slash > 0 && description.model && description.recoveries.includes("credentials")
    ? runCredential(context, testCase.sessionModelId.slice(0, slash))
    : undefined;
  return {
    title: description.title,
    message: description.message,
    recoveries: description.recoveries,
    model: description.model ?? null,
    request_id: providerRequestId(error) ?? null,
    factory_ui_origin: testCase.origin,
    session_model_id: testCase.sessionModelId ?? null,
    credential: resolvedCredential ? { label: resolvedCredential.label, owner_id: resolvedCredential.ownerId ?? null } : null,
    target: testCase.target ? {
      factory_project_id: testCase.target.factoryProjectId,
      session_url: testCase.target.sessionUrl
    } : null
  };
}

for (const testCase of cases) {
  currentCase = testCase;
  if (testCase.origin === null) delete process.env.MASTRACODE_PUBLIC_URL;
  else process.env.MASTRACODE_PUBLIC_URL = testCase.origin;
  const error = new Error(testCase.error.message);
  if (testCase.error.name) error.name = testCase.error.name;
  if (testCase.error.modelId) error.modelId = testCase.error.modelId;
  if (testCase.error.requestId) error.requestId = testCase.error.requestId;
  const requestContext = requestContextFor(testCase);
  const input = nativeInputFor(testCase, error, requestContext);
  const expected = runErrorCard(error, { requestContext, target: testCase.target ?? undefined });
  console.log(JSON.stringify({ kind: "card", name: testCase.name, input, expected: { card: expected } }));
}
