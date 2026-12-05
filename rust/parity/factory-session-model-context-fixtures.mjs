import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';

// Run only in the disposable, network-unshared PostgreSQL parity lab.
const connectionString = 'postgres://factory:factory@127.0.0.1:54339/scarlett_session_policy';
assert.equal(process.env.SCARLETT_SESSION_POLICY_DISPOSABLE_DB, 'yes');
assert.equal(process.env.SCARLETT_SESSION_POLICY_TEST_URL, connectionString);
assert.ok(process.argv[2], 'pass the pinned node_modules path');
const original = file => import(pathToFileURL(resolve(process.argv[2], file)).href);
const [
  { PgFactoryStorage }, { RequestContext }, { resolveFactoryModelPolicy, routedPersonalDefaults },
  { createSourceControlSessionLookup }, { sessionAddressSchema }, { FactoryProjectsStorage },
  { SourceControlStorage }, { WorkItemsStorage }, { ModelDefaultsStorage },
  { resolveRoutedModelDefaults },
] = await Promise.all([
  original('@mastra/pg/dist/index.js'),
  original('@mastra/core/dist/request-context/index.js'),
  original('@mastra/factory/dist/session/credential-policy.js'),
  original('@mastra/factory/dist/session/factory-session.js'),
  original('@mastra/factory/dist/routes/model-pack-routes.js'),
  original('@mastra/factory/dist/storage/domains/projects/base.js'),
  original('@mastra/factory/dist/storage/domains/source-control/base.js'),
  original('@mastra/factory/dist/storage/domains/work-items/base.js'),
  original('@mastra/factory/dist/storage/domains/model-defaults/base.js'),
  original('@mastra/factory/dist/session/routed-model-defaults.js'),
]);
const fixtures = JSON.parse(await readFile(new URL('./factory-session-model-context-fixtures.json', import.meta.url), 'utf8'));
const principal = { orgId: 'org-fixture-local', userId: 'user-fixture-principal' };
const integrations = ['fixture-git'];
const now = new Date('2026-01-02T03:04:05Z');
const uuid = n => `a0b1c2d3-e4f5-6789-abcd-${n.toString(16).padStart(12, '0')}`;
const projectIds = { interactive: uuid(10), factory: uuid(11), other: uuid(12), fixed: uuid(13), personal: uuid(14) };
const storage = new PgFactoryStorage({ connectionString });
const projects = storage.registerDomain(new FactoryProjectsStorage());
const source = storage.registerDomain(new SourceControlStorage());
const workItems = storage.registerDomain(new WorkItemsStorage());
const defaults = storage.registerDomain(new ModelDefaultsStorage());
const sourceControl = createSourceControlSessionLookup(integrations.map(id => source.forIntegration(id)));
const insert = (collection, row) => storage.ops.insertOne(collection, row);

function addressFor(fixture) {
  const resourceId = fixture.projectResource ? projectIds[fixture.projectResource].toUpperCase() : fixture.resourceId ?? 'shared-fixture-resource';
  const sessionId = fixture.projectResource ? resourceId : fixture.implicitSession ? undefined : fixture.name;
  return { resourceId, threadId: fixture.missingThread ? undefined : `thread-${fixture.name}`, sessionId };
}

try {
  await storage.init();
  for (const domain of [projects, source, workItems, defaults]) await domain.ensureReady();
  for (const [name, id] of Object.entries(projectIds)) {
    await insert('factory_projects', {
      id, org_id: name === 'other' ? 'org-fixture-other' : principal.orgId,
      name, created_by: principal.userId,
      model_scope: name === 'other' || name === 'fixed' ? 'factory' : name === 'personal' ? 'user' : 'hybrid',
      default_model_id: 'fixture/legacy-project-default', created_at: now, updated_at: now,
      ...(name !== 'factory' ? {} : {
        model_packs: [{ id: 'current', name: 'Current', models: [{ modelId: 'fixture/pack-default', thinkingLevel: 'medium' }] }],
        default_model_pack_id: 'current',
      }),
    });
  }
  for (const [offset, integration] of ['fixture-git', 'unconfigured-fixture-git'].entries()) {
    const connection = uuid(20 + offset);
    await insert('factory_project_source_control_connections', {
      id: connection, factory_project_id: projectIds.interactive, integration_id: integration,
      installation_id: uuid(30 + offset), created_by_user_id: principal.userId, created_at: now,
    });
    await insert('factory_project_repositories', {
      id: uuid(40 + offset), connection_id: connection, repository_id: uuid(50 + offset), created_at: now, updated_at: now,
    });
  }
  await insert('factory_project_repositories', {
    id: uuid(42), connection_id: 'malformed-unrelated-connection', repository_id: uuid(52), created_at: now, updated_at: now,
  });
  await insert('user_default_models', {
    id: uuid(60), org_id: principal.orgId, user_id: 'user-fixture-owner', model_id: 'fixture/owner-default', thinking_level: 'high', updated_at: now,
  });
  await insert('user_default_models', {
    id: uuid(61), org_id: principal.orgId, user_id: principal.userId, model_id: 'fixture/principal-default', thinking_level: 'not-a-setting', updated_at: now,
  });
  for (const [index, fixture] of fixtures.entries()) {
    const input = addressFor(fixture);
    const address = sessionAddressSchema.safeParse(input);
    if (!address.success) {
      console.log(JSON.stringify({ name: fixture.name, principal, integrations, input, expected: { error: 'invalid_session_context' } }));
      continue;
    }
    if (fixture.source) {
      const row = fixture.source;
      await insert('source_control_sessions', {
        id: uuid(100 + index), session_id: address.data.sessionId,
        project_repository_id: uuid(row.missingRepository ? 49 : row.unconfiguredPartition ? 41 : 40),
        factory_project_id: row.project ? projectIds[row.project] : null, org_id: row.orgId ?? principal.orgId, user_id: row.userId ?? principal.userId,
        visibility: row.visibility ?? 'org', branch: `fixture/${fixture.name}`, base_branch: 'main', created_at: now, updated_at: now,
      });
    }
    for (const [offset, project] of (fixture.bindings ?? []).entries()) {
      await insert('factory_run_bindings', {
        id: uuid(200 + 2 * index + offset), org_id: principal.orgId, factory_project_id: projectIds[project],
        work_item_id: 'fixture-work-item', role: 'fixture-role', thread_id: address.data.threadId,
        resource_id: fixture.mismatchedBinding ? 'different-fixture-resource' : address.data.resourceId,
        session_id: address.data.sessionId, branch: 'fixture-branch', status: fixture.historical || offset === 1 ? 'revoked' : 'active', created_at: now,
      });
    }
    const request = new RequestContext();
    request.set('user', { id: principal.userId, organizationId: principal.orgId });
    request.set('controller', address.data);
    let expected;
    try {
      const policy = await resolveFactoryModelPolicy(request, { sourceControl, projects, workItems });
      const personal = await routedPersonalDefaults(policy.tenant, defaults);
      const { modelPackSet } = await resolveRoutedModelDefaults(request, { sourceControl, projects, workItems, modelDefaults: defaults });
      expected = {
        tenant: policy.tenant, factoryProjectId: policy.factoryProjectId ?? null, factoryDefaultModelId: policy.factoryDefaultModelId ?? null,
        defaultModelId: policy.tenant.credentialScope === 'factory' ? policy.factoryDefaultModelId ?? null : personal?.modelId ?? null,
        personalThinkingLevel: personal?.thinkingLevel ?? null,
        ...modelPackSet,
      };
    } catch (error) {
      // Storage errors are not policy receipts. Let them fail the oracle, not become expected results.
      if (!(error instanceof Error) || !error.message.startsWith('Factory session ') && !error.message.startsWith('Factory model policy ')) throw error;
      expected = { error: error.message };
    }
    console.log(JSON.stringify({ name: fixture.name, principal, integrations, input, expected }));
  }
} finally {
  await storage.close();
}
