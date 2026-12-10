import { readFileSync, writeFileSync } from "node:fs";

const [idlePath, activePath, ownedPath, outPath] = process.argv.slice(2);
const load = (file) => JSON.parse(readFileSync(file, "utf8"));

const seen = new Map();
const label = (id) => {
  if (!seen.has(id)) {
    seen.set(id, seen.size === 0 ? "first" : `id-${seen.size}`);
  }
  return seen.get(id);
};

const projectRequests = (rows) =>
  rows.map(({ name, input, status, body }) => ({
    name,
    input,
    status,
    body: body?.notificationId === undefined ? body : { ...body, notificationId: label(body.notificationId) },
  }));

const projectRecord = (record) => ({ ...record, id: label(record.id) });

const idle = load(idlePath);
const active = load(activePath);

const fixture = {
  idle: {
    requests: projectRequests(idle.requests),
    records: idle.records.map(projectRecord),
    messages: idle.messages,
  },
  active: {
    requests: projectRequests(active.requests),
    records: active.records.map(projectRecord),
    providerRequests: active.providerRequests,
  },
  owned: projectRequests(load(ownedPath).requests),
};

writeFileSync(outPath, `${JSON.stringify(fixture, null, 2)}\n`);
