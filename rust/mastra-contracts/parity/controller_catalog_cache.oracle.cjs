// Run: node rust/mastra-contracts/parity/controller_catalog_cache.oracle.cjs <installed-agent-controller-bundle.js>
// Evaluates the installed class body verbatim with an injected monotonic clock
// and scripted deferred gateway/model futures. No live provider transports.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = process.argv[2] || process.env.MASTRA_CONTROLLER_BUNDLE;
assert.ok(path, 'pass the installed agent-controller bundle path as argv[2] or MASTRA_CONTROLLER_BUNDLE');
const text = fs.readFileSync(path, 'utf8');
const start = text.indexOf('var ModelCatalogCache = class {');
const end = text.indexOf('\n};\n// src/agent-controller/message-author.ts', start);
assert.notEqual(start, -1, 'installed ModelCatalogCache class start');
assert.notEqual(end, -1, 'installed ModelCatalogCache class end');
let now = 0;
class ScriptDate extends Date { static now() { return now; } }
const cacheConstants = ['MODEL_CATALOG_TTL_MS', 'REMOTE_CATALOG_REFRESH_MS', 'REMOTE_CATALOG_RETRY_MS'];
const constantsSource = cacheConstants.map((name) => {
  const declaration = text.match(new RegExp(`^const ${name} = [\\d.eE+_-]+;$`, 'm'));
  assert.ok(declaration, `installed cache constant ${name}`);
  return declaration[0];
}).join('\n');
const source = `${constantsSource}\n${text.slice(start, end + 3)}; return ModelCatalogCache;`;
const ModelCatalogCache = new Function('Date', source)(ScriptDate);

const deferred = () => {
  let resolve;
  let reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
};
const scriptedManager = (gateways, listModels = async (registry) => registry) => {
  const pending = new Map();
  const counts = new Map();
  return {
    gateways, pending, counts, listModelsForProviders: listModels,
    fetchGatewayProviders(gateway) {
      counts.set(gateway, (counts.get(gateway) || 0) + 1);
      const work = deferred();
      const queue = pending.get(gateway) || [];
      queue.push(work);
      pending.set(gateway, queue);
      return work.promise;
    },
    mergeProviders(entries) { return entries; },
  };
};
const tick = async () => new Promise((resolve) => setImmediate(resolve));
const take = (manager, gateway) => {
  const work = (manager.pending.get(gateway) || []).shift();
  assert.ok(work, `expected pending fetch for ${gateway}`);
  return work;
};

(async () => {
  // Cold calls share one build and one remote fetch; the first caller waits.
  now = 0;
  const coldManager = scriptedManager(['remote']);
  const coldCache = new ModelCatalogCache(coldManager, (name) => name === 'remote');
  const coldA = coldCache.list();
  const coldB = coldCache.list();
  assert.equal(coldManager.counts.get('remote'), 1);
  take(coldManager, 'remote').resolve({ provider: { models: [] } });
  assert.deepEqual(await coldA, await coldB);

  // Refresh occurs in the background and a falsy result preserves the prior snapshot for 60s.
  now = 300_001;
  const refreshCall = coldCache.list();
  await tick();
  const warmRefresh = take(coldManager, 'remote');
  const freshBuilt = await refreshCall;
  assert.deepEqual(await coldCache.list(), freshBuilt);
  assert.equal(coldManager.counts.get('remote'), 2);
  warmRefresh.resolve(undefined);
  await tick();
  now = 360_000;
  await coldCache.list();
  assert.equal(coldManager.counts.get('remote'), 2);
  now = 360_001;
  await coldCache.list();
  assert.equal(coldManager.counts.get('remote'), 3);
  take(coldManager, 'remote').resolve({ provider: { models: [] } });
  await tick();

  // A newly cold gateway during a build neither starts a fetch nor adds a wait.
  now = 400_000;
  const addingManager = scriptedManager(['local']);
  const addingCache = new ModelCatalogCache(addingManager, (name) => name !== 'local');
  const originalBuild = addingCache.list();
  await tick();
  const localWork = take(addingManager, 'local');
  addingManager.gateways.push('late-cold');
  const joinedBuild = addingCache.list();
  await tick();
  assert.equal(addingManager.counts.get('late-cold'), undefined);
  localWork.resolve({ local: {} });
  assert.deepEqual(await joinedBuild, await originalBuild);
  assert.equal(addingManager.counts.get('late-cold'), undefined);

  // Removing a newly cold gateway restores the valid old catalog before joining its build.
  now = 450_000;
  const heldManager = scriptedManager(['local']);
  const heldCache = new ModelCatalogCache(heldManager, (name) => name !== 'local');
  const baselineCall = heldCache.list();
  await tick();
  take(heldManager, 'local').resolve({ baseline: {} });
  const baseline = await baselineCall;
  heldManager.gateways.push('held-cold');
  const heldBuild = heldCache.list();
  await tick();
  const heldLocal = take(heldManager, 'local');
  const heldRemote = take(heldManager, 'held-cold');
  heldLocal.resolve({ changed: {} });
  await tick();
  heldManager.gateways.pop();
  assert.deepEqual(await heldCache.list(), baseline);
  assert.equal(heldManager.counts.get('held-cold'), 1);
  heldRemote.resolve({ remote: {} });
  await heldBuild;

  // An invalidated old build may merge/return, but cannot cache or clear the newer build.
  now = 500_000;
  const listGates = [];
  const invalidManager = scriptedManager(['local'], (registry) => {
    const gate = deferred();
    listGates.push({ registry, gate });
    return gate.promise;
  });
  const invalidCache = new ModelCatalogCache(invalidManager, () => false);
  const oldCall = invalidCache.list();
  await tick();
  const oldFetch = take(invalidManager, 'local');
  invalidCache.invalidate();
  const newCall = invalidCache.list();
  await tick();
  const newFetch = take(invalidManager, 'local');
  oldFetch.resolve({ older: {} });
  await tick();
  const oldList = listGates.find(({ registry }) => registry[0].providers.older);
  assert.ok(oldList, 'old build reached the merge/model-list boundary after invalidation');
  newFetch.resolve({ newer: {} });
  await tick();
  const newList = listGates.find(({ registry }) => registry[0].providers.newer);
  assert.ok(newList, 'new generation reached model listing');
  oldList.gate.resolve('old-result');
  assert.equal(await oldCall, 'old-result');
  const currentBuild = invalidCache.list();
  assert.equal(invalidManager.counts.get('local'), 2, 'old completion did not clear the newer build');
  newList.gate.resolve('new-result');
  assert.equal(await newCall, 'new-result');
  assert.equal(await currentBuild, 'new-result');
  assert.equal(await invalidCache.list(), 'new-result');

  // GatewayManager converts gateway.fetchProviders rejection to undefined. A
  // downstream model-list rejection still rejects the build and must be retryable.
  now = 600_000;
  let rejectFirstList = true;
  const rejectedManager = scriptedManager(['local'], (registry) => {
    if (rejectFirstList) {
      rejectFirstList = false;
      return Promise.reject(new Error('scripted model-list failure'));
    }
    return Promise.resolve(registry);
  });
  const rejectedCache = new ModelCatalogCache(rejectedManager, () => false);
  const rejected = rejectedCache.list();
  take(rejectedManager, 'local').resolve({ initial: {} });
  await assert.rejects(rejected, /scripted model-list failure/);
  const recovered = rejectedCache.list();
  assert.equal(rejectedManager.counts.get('local'), 2);
  take(rejectedManager, 'local').resolve({ recovered: {} });
  assert.deepEqual(await recovered, [{ gateway: 'local', providers: { recovered: {} } }]);

  // A remote completion after merge and while model listing is pending stales that build.
  now = 0;
  let listing = null;
  const listModels = (registry) => {
    if (!listing) return Promise.resolve(registry);
    const current = listing;
    listing = null;
    return current.promise;
  };
  const racingManager = scriptedManager(['remote'], listModels);
  const racingCache = new ModelCatalogCache(racingManager, (name) => name === 'remote');
  const initial = racingCache.list();
  take(racingManager, 'remote').resolve({ first: {} });
  await initial;
  now = 300_001;
  const firstListing = listing = deferred();
  const rebuilding = racingCache.list();
  await tick();
  const refresh = take(racingManager, 'remote');
  refresh.resolve({ second: {} });
  await tick();
  firstListing.resolve('built-before-refresh-publication');
  await rebuilding;
  const secondListing = listing = deferred();
  const next = racingCache.list();
  await tick();
  assert.equal(racingManager.counts.get('remote'), 2);
  secondListing.resolve('rebuilt-after-refresh-publication');
  assert.equal(await next, 'rebuilt-after-refresh-publication');

  console.log('installed ModelCatalogCache oracle passed cold/single-flight, stale retry, cold-gateway add/remove during build, invalidated-old-merge, rejection recovery, and concurrent remote completion');
})().catch((error) => { console.error(error); process.exitCode = 1; });
