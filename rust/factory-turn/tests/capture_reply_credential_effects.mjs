import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const factoryDist = process.env.FACTORY_DIST;
if (!factoryDist) throw new Error("FACTORY_DIST is required");

const processorUrl = pathToFileURL(resolve(factoryDist, "session/reply-credential-processor.js")).href;
const resolverUrl = pathToFileURL(resolve(factoryDist, "../../code-sdk/dist/agents/credential-resolver.js")).href;
const { FactoryReplyCredentialProcessor } = await import(processorUrl);
const { prepareCredentialTenant, setCredentialStoreProvider } = await import(resolverUrl);
const processor = new FactoryReplyCredentialProcessor();
const tenant = { orgId: "org_1", userId: "u1", credentialScope: "user" };
const user = { id: "u1", organizationId: "org_1" };
const effectTrace = [];

function installStore(getCredential) {
  setCredentialStoreProvider(() => {
    effectTrace.push("store-provider");
    return {
      get(credentialId) {
        effectTrace.push(`get:${credentialId}`);
        return getCredential(credentialId);
      }
    };
  }, async () => tenant);
}

function messageList(messages) {
  return { get: { response: { db: () => messages } } };
}

function run(messages, requestContext) {
  let error;
  try {
    processor.processOutputStep({ messageList: messageList(messages), requestContext });
  } catch (caught) {
    error = caught instanceof Error ? caught.message : String(caught);
  }
  return { error: error ?? null, effectTrace: [...effectTrace], messages };
}

installStore(() => undefined);
const noOpContext = new Map([["user", user]]);
await prepareCredentialTenant(noOpContext);
effectTrace.length = 0;
const noOpMessages = [
  { role: "assistant", content: { metadata: { provider: "anthropic", credentialLabel: "already-stamped" } } },
  { role: "user", content: { metadata: { provider: "anthropic" } } },
  { role: "assistant", content: { metadata: { provider: 3 } } },
  { role: "assistant", content: {} }
];
const noOpList = messageList(noOpMessages);
const noOp = {
  sameMessageList: processor.processOutputStep({ messageList: noOpList, requestContext: noOpContext }) === noOpList,
  effectTrace: [...effectTrace],
  messages: noOpMessages
};

setCredentialStoreProvider(() => {
  effectTrace.push("store-provider");
  throw new Error("store-error");
}, async () => tenant);
effectTrace.length = 0;
const tenantErrorMessages = [
  { role: "assistant", content: { metadata: { provider: "anthropic" } } }
];
const tenantError = run(tenantErrorMessages, {
  get(key) {
    if (key === "mastracode__credentialPolicy") throw new Error("tenant-error");
    return user;
  }
});

installStore((credentialId) => {
  if (credentialId === "anthropic") return { type: "api_key" };
  if (credentialId === "openai-codex") throw new Error("first-store-error");
  if (credentialId === "xai") throw new Error("later-store-error");
  return undefined;
});
const credentialErrorContext = new Map([["user", user]]);
await prepareCredentialTenant(credentialErrorContext);
effectTrace.length = 0;
const credentialError = run([
  { role: "assistant", content: { metadata: { provider: "anthropic" } } },
  { role: "assistant", content: { metadata: { provider: "openai.responses" } } },
  { role: "assistant", content: { metadata: { provider: "xai" } } }
], credentialErrorContext);

setCredentialStoreProvider(() => {
  effectTrace.push("store-provider");
  throw new Error("store-provider-error");
}, async () => tenant);
const storeErrorContext = new Map([["user", user]]);
await prepareCredentialTenant(storeErrorContext);
effectTrace.length = 0;
const storeError = run([
  { role: "assistant", content: { metadata: { provider: "anthropic" } } }
], storeErrorContext);

console.log(JSON.stringify({ noOp, tenantError, credentialError, storeError }, null, 2));
