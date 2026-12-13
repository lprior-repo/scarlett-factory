// Run only inside the agent oracle's disposable Postgres/network namespace.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { createServer, request } from 'node:http';
import { setTimeout } from 'node:timers/promises';

const [kind, database] = process.argv.slice(2);
const thread = 'cancel-existing';
const marker = '[stream-cancel]';
let held;
const provider = createServer(async (req, res) => {
  try {
    assert.equal(req.url, '/v1/responses');
    const chunks = [];
    for await (const chunk of req) chunks.push(chunk);
    const body = Buffer.concat(chunks);
    const cancel = JSON.parse(body).input.at(-1)?.content?.some(part => part.text === marker);
    const answer = await fetch('http://127.0.0.1:4131/v1/responses', {
      method: 'POST', body, headers: { 'content-type': 'application/json' },
      signal: AbortSignal.timeout(5000),
    });
    assert.equal(answer.status, 200);
    const events = await answer.text();
    if (!cancel) {
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      res.end(events);
      return;
    }
    const frames = events.split('\n\n');
    const delta = frames.findIndex(frame => frame.startsWith('event: response.output_text.delta\n'));
    const tail = frames.slice(delta + 1);
    assert.ok(delta >= 0 && tail.some(frame => frame.startsWith('event: response.completed\n')));
    held = { response: res, closed: once(res, 'close'), terminal: tail.join('\n\n') };
    res.writeHead(200, { 'content-type': 'text/event-stream' });
    res.write(`${frames.slice(0, delta + 1).join('\n\n')}\n\n`);
  } catch (error) {
    console.error(error);
    res.destroy();
  }
});

function snapshot() {
  return JSON.parse(execFileSync('psql', [database, '-XqAt', '-v', 'ON_ERROR_STOP=1', '-c', `
    SELECT json_build_object(
      'messages', (SELECT coalesce(json_agg(m ORDER BY m.id),'[]') FROM mastra_messages m WHERE thread_id='cancel-existing'),
      'pending', (SELECT json_agg("pendingMessageTokens") FROM mastra_observational_memory WHERE "threadId"='cancel-existing')
    );`], { encoding: 'utf8' }));
}

function stream(text, onPartial) {
  return new Promise((resolve, reject) => {
    let disconnected = false;
    let data = '';
    const body = JSON.stringify({ messages: text, model: 'openai/gpt-4o-mini',
      instructions: 'Be helpful', activeTools: [], memory: { thread, resource: 'local' } });
    const req = request({ host: '127.0.0.1', port: 4127, path: '/api/agents/code-agent/stream',
      method: 'POST', headers: { 'content-type': 'application/json', 'content-length': Buffer.byteLength(body) } }, res => {
      res.setEncoding('utf8');
      res.on('error', error => { if (!disconnected) reject(error); });
      res.on('data', chunk => {
        if (disconnected) return;
        data += chunk;
        if (!onPartial || res.statusCode !== 200) return;
        const complete = data.lastIndexOf('\n\n');
        if (complete < 0) return;
        const frames = data.slice(0, complete).split('\n\n');
        data = data.slice(complete + 2);
        for (const frame of frames) {
          if (!frame.startsWith('data: {')) continue;
          const event = JSON.parse(frame.slice(6));
          if (event.type !== 'text-delta' || event.payload.text !== `oracle:${text}`) continue;
          disconnected = true;
          const inFlight = onPartial();
          req.destroy();
          resolve(inFlight);
          break;
        }
      });
      res.on('end', () => {
        if (disconnected) return;
        if (onPartial || res.statusCode !== 200 || !data.includes('"type":"finish"')) {
          reject(new Error(`Stream ${res.statusCode} did not reach its expected boundary: ${data.slice(0, 500)}`));
        } else resolve();
      });
    });
    req.setTimeout(8000, () => req.destroy(new Error('Stream did not reach its expected boundary')));
    req.on('error', error => { if (!disconnected) reject(error); });
    req.end(body);
  });
}

provider.listen(4132, '127.0.0.1');
await once(provider, 'listening');
try {
  await stream('Persist this seed.');
  const before = snapshot();
  assert.equal(before.messages.length, 2);
  assert.equal(before.pending.length, 1);
  assert.ok(before.pending[0] > 0);
  const inFlight = await stream(marker, snapshot);
  assert.ok(held);
  const upstreamClosed = await Promise.race([
    held.closed.then(() => true),
    setTimeout(2000, false, { ref: false }),
  ]);
  const after = snapshot();
  assert.deepEqual(inFlight.messages, before.messages, 'partial text must not save messages');
  assert.deepEqual(after.messages, before.messages, 'disconnect before terminal must not save messages');
  if (kind === 'native') {
    assert.ok(upstreamClosed, 'native disconnect must release the upstream stream');
    assert.deepEqual(inFlight.pending, before.pending, 'partial text must not publish pending tokens');
    assert.deepEqual(after.pending, before.pending, 'disconnect must not publish pending tokens');
  }
  // The shipped server can keep producing after its client is gone. Let it
  // finish so the artifact shows whether it persists the abandoned turn.
  if (!upstreamClosed) {
    held.response.end(held.terminal);
    await held.closed;
  }
  await stream('Finish unrelated app traffic.');
  const control = snapshot();
  if (kind === 'native') {
    assert.equal(control.messages.length, 4, 'only the seed and control turns may have saved');
    assert.ok(!JSON.stringify(control.messages).includes(marker), 'abandoned turn must not appear in history');
    assert.ok(control.pending[0] > before.pending[0], 'successful control must publish pending tokens');
  }
  const counts = [before, inFlight, after, control].map(s => ({ messages: s.messages.length, pending: s.pending }));
  console.log(JSON.stringify({ kind, upstreamClosed, counts }));
} finally {
  provider.close();
  provider.closeAllConnections();
}
