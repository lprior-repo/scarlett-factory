import { resolve } from "node:path";
import { pathToFileURL } from "node:url";

const dist = process.env.FACTORY_DIST ?? resolve(import.meta.dirname, "../../../node_modules/@mastra/factory/dist");
const { upsertFactoryTriageComment } = await import(pathToFileURL(resolve(dist, "integrations/github/session-subscriptions.js")));
const project = "factory/project #1";
const controllerSession = "controller-session";
const sessionId = "canonical session";
const threadId = "thread/1";
const orgId = "fixture-org";
const linkId = "link-1";
const connectionId = "connection-1";
const repositoryId = "repository-1";
const installId = "installation-1";
const baseBody = "<!-- mastra-factory-triage -->\nTriage summary";
const providerResult = { action: "created", commentId: "902", url: "https://github.example.invalid/acme/widgets/issues/42#comment-902" };

const cases = [
  { name: "original_public_result", externalId: "789" },
  { name: "existing_footer_replaced", externalId: "789", body: `${baseBody}\n\n<!-- mastra-factory-session -->\n<sub>[Factory session](https://old.example.invalid)</sub>\n` },
  { name: "no_public_origin_strips_footer", externalId: "789", body: `${baseBody}\n\n<!-- mastra-factory-session -->\n<sub>[Factory session](https://old.example.invalid)</sub>\n`, publicOrigin: null },
  { name: "own_repository_missing", externalId: "789", own: false },
  { name: "wrong_factory_session", externalId: "789", foreign: true },
  { name: "no_installation" },
  { name: "lookup_failure", externalId: "789", failure: "installation lookup failed" },
  { name: "provider_failure", externalId: "789", providerFailure: "upsert failed" },
  { name: "binary", externalId: "0b10" },
  { name: "octal", externalId: "0o10" },
  { name: "hex_with_bom", externalId: "\ufeff0x1e5\ufeff" },
  { name: "signed_decimal", externalId: " +789 " },
  { name: "sign_inside_hex", externalId: "0x+2" },
  { name: "signed_binary", externalId: "-0b10" },
  { name: "max_safe_integer", externalId: "9007199254740991" },
  { name: "unsafe_integer", externalId: "9007199254740992" },
  { name: "fraction", externalId: "1.5" },
  { name: "zero", externalId: "0" },
];

function answer(calls, name, result, failure) {
  return async (...args) => {
    calls.push({ name, args });
    if (failure !== undefined) throw new Error(failure);
    return result;
  };
}

async function run(spec) {
  const calls = [];
  const publicOrigin = spec.publicOrigin === undefined ? " https://factory.example.invalid/// " : spec.publicOrigin;
  if (publicOrigin === null) delete process.env.MASTRACODE_PUBLIC_URL;
  else process.env.MASTRACODE_PUBLIC_URL = publicOrigin;
  const requestContext = {
    get(key) {
      if (key === "user") return { id: "fixture-user", workosId: "fixture-workos", organizationId: orgId };
      if (key === "controller") return {
        sessionId: controllerSession,
        session: { id: sessionId, ownerId: "fixture-owner" },
        threadId,
        getState: () => ({ factoryProjectId: project }),
      };
    },
  };
  const row = { orgId, factoryProjectId: spec.foreign ? "wrong-factory" : project, projectRepositoryId: spec.own === false ? null : linkId };
  const repo = { id: repositoryId, externalId: "repository-external", slug: "acme/widgets" };
  const github = {
    sourceControlStorage: {
      integrationId: "github",
      sessions: { getBySessionId: answer(calls, "sessions.getBySessionId", row) },
      connections: { list: answer(calls, "connections.list", [{ id: connectionId, integrationId: "github", installationId: installId }]) },
      projectRepositories: { listByProject: answer(calls, "projectRepositories.listByProject", [{ id: linkId, connectionId, repositoryId, inEnvironment: true, position: 0, createdAt: new Date(0) }]) },
      repositories: { get: answer(calls, "repositories.get", repo) },
      installations: { get: answer(calls, "installations.get", spec.externalId === undefined ? null : { externalId: spec.externalId }, spec.failure) },
    },
    upsertFactoryTriageComment: answer(calls, "upsertFactoryTriageComment", providerResult, spec.providerFailure),
  };
  const input = { issueNumber: 42, body: spec.body ?? baseBody };
  let outcome;
  try {
    outcome = { value: await upsertFactoryTriageComment(requestContext, input, github) };
  } catch (error) {
    outcome = { error: error.message };
  }
  return { spec, input, publicOrigin, outcome, calls };
}

const captured = [];
for (const spec of cases) captured.push(await run(spec));
process.stdout.write(`${JSON.stringify(captured, null, 2)}\n`);
