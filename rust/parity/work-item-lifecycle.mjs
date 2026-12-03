import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';

const url = 'postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity';
assert.equal(process.env.SCARLETT_PARITY_DISPOSABLE_DB, 'yes', 'requires the isolated parity lab');
assert.equal(process.env.DATABASE_URL, url, 'requires the disposable parity database');
const port = Number(process.argv[2]);
assert.ok(Number.isInteger(port) && port >= 1024 && port <= 65535, 'supply the isolated HTTP port');
const base = `http://127.0.0.1:${port}`;

async function request(method, path, body) {
  const response = await fetch(`${base}${path}`, {
    method,
    redirect: 'error',
    signal: AbortSignal.timeout(10000),
    headers: { accept: 'application/json', ...(body && { 'content-type': 'application/json' }) },
    body: body && JSON.stringify(body),
  });
  assert.match(response.headers.get('content-type') ?? '', /^application\/json\b/, `${method} ${path}`);
  return { status: response.status, body: await response.json() };
}

async function json(status, method, path, body) {
  const result = await request(method, path, body);
  assert.equal(result.status, status, `${method} ${path}: ${JSON.stringify(result.body)}`);
  return result.body;
}

async function* frames(body) {
  let pending = '';
  for await (const chunk of body.pipeThrough(new TextDecoderStream())) {
    pending += chunk;
    let boundary;
    while ((boundary = /\r?\n\r?\n/.exec(pending))) {
      const frame = pending.slice(0, boundary.index);
      pending = pending.slice(boundary.index + boundary[0].length);
      yield frame;
    }
  }
}

async function assertFeedStarts(path) {
  const stream = new AbortController();
  try {
    const response = await fetch(`${base}${path}`, {
      headers: { accept: 'text/event-stream' },
      redirect: 'error',
      signal: AbortSignal.any([stream.signal, AbortSignal.timeout(10000)]),
    });
    assert.equal(response.status, 200);
    assert.match(response.headers.get('content-type') ?? '', /^text\/event-stream\b/);
    for await (const frame of frames(response.body)) {
      assert.equal(frame, ': ping');
      return;
    }
    assert.fail('board feed ended without sending its initial ping');
  } finally {
    stream.abort();
  }
}

async function scenario() {
  // Given a fresh project with a seeded Work board and a card in intake.
  const projectName = 'Rust parity lifecycle';
  const { project } = await json(201, 'POST', '/web/factory/projects', { name: projectName });
  assert.equal(project.name, projectName);
  const { projects } = await json(200, 'GET', '/web/factory/projects');
  const listed = projects.find(entry => entry.id === project.id);
  assert.deepEqual(listed, { ...project, repositories: [] });
  const root = `/web/factory/projects/${encodeURIComponent(project.id)}`;
  const { board } = await json(200, 'GET', `${root}/boards/work`);
  assert.equal(board.key, 'work');
  assert.equal(board.phases[0].key, 'intake');
  const title = 'Governed Rust parity move';
  const cards = `${root}/work-items`;
  const { workItem } = await json(200, 'POST', cards, { title, board: 'work' });
  assert.equal(workItem.title, title);
  assert.deepEqual(workItem.stages, ['intake']);
  assert.ok(Number.isInteger(workItem.revision) && workItem.revision > 0);

  await assertFeedStarts(`${root}/feed-events`);
  const movePath = `${cards}/${encodeURIComponent(workItem.id)}/transition`;
  const move = async (status, stage, expectedRevision) => {
    const { result } = await json(status, 'POST', movePath, {
      board: 'work', stage, expectedRevision, requestId: randomUUID(), cause: 'Rust parity fixture',
    });
    return result;
  };
  const readCard = async () => {
    const { workItems } = await json(200, 'GET', `${cards}?workItemId=${encodeURIComponent(workItem.id)}`);
    assert.equal(workItems.length, 1);
    assert.equal(workItems[0].id, workItem.id);
    return workItems[0];
  };

  // When a human cancels the card, then the move settles and the saved revision advances.
  const accepted = await move(200, 'canceled', workItem.revision);
  assert.equal(accepted.status, 'accepted');
  assert.equal(accepted.itemId, workItem.id);
  assert.equal(accepted.stage, 'canceled');
  assert.ok(accepted.revision > workItem.revision);
  const canceled = await readCard();
  assert.deepEqual(canceled.stages, ['canceled']);
  assert.equal(canceled.revision, accepted.revision);

  // A stale but otherwise valid move, and an illegal move at the current revision, cannot change it.
  const stale = await move(409, 'intake', workItem.revision);
  assert.equal(stale.status, 'rejected');
  assert.equal(stale.code, 'stale');
  const illegal = await move(422, 'done', canceled.revision);
  assert.equal(illegal.status, 'rejected');
  assert.equal(illegal.code, 'invalid_transition');
  const unchanged = await readCard();
  assert.deepEqual(unchanged.stages, ['canceled']);
  assert.equal(unchanged.revision, canceled.revision);
  console.log('PASS: seeded Work board, live feed ping, saved cancellation, and rejected stale and illegal moves');
}

await scenario();
