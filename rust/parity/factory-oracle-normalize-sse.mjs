import { createInterface } from 'node:readline';

class Scalar {
  constructor(source) {
    this.source = source;
  }
}

function canonical(value) {
  if (value instanceof Scalar) return value.source;
  if (Array.isArray(value)) return `[${value.map(canonical).join(',')}]`;
  if (value === null || typeof value !== 'object') return JSON.stringify(value);
  return `{${Object.keys(value).sort().map(key => `${JSON.stringify(key)}:${canonical(value[key])}`).join(',')}}`;
}

function normalizeDataLine(line) {
  const payload = line.slice(6);
  if (!line.startsWith('data: ') || !/^\s*[{[]/.test(payload)) return line;
  let value;
  try {
    value = JSON.parse(payload, (_key, value, context) => {
      if (value !== null && typeof value === 'object') return value;
      if (context?.source === undefined) throw new Error('JSON.parse must expose raw scalar source');
      return new Scalar(context.source);
    });
  } catch (error) {
    if (error instanceof SyntaxError) return line;
    throw error;
  }
  return `data: ${canonical(value)}${line.endsWith('\r') ? '\r' : ''}`;
}

// Provider ids differ between runs. Each distinct id maps to a placeholder by
// first appearance, so equal ids on both sides and their cross-references still
// compare equal.
const providerIds = new Map();
const providerIdCounts = { msg: 0, resp: 0 };
function stableProviderIds(text) {
  return text.replace(/\b(msg|resp)_[A-Za-z0-9]+/g, id => {
    let placeholder = providerIds.get(id);
    if (placeholder === undefined) {
      const kind = id.slice(0, id.indexOf('_'));
      providerIdCounts[kind] += 1;
      placeholder = `${kind}_${providerIdCounts[kind]}`;
      providerIds.set(id, placeholder);
    }
    return placeholder;
  });
}

for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  const record = JSON.parse(line);
  if (record.headers['content-type']?.startsWith('text/event-stream') && typeof record.body === 'string') {
    record.body = record.body.split('\n').map(normalizeDataLine).join('\n');
  }
  process.stdout.write(`${stableProviderIds(canonical(record))}\n`);
}
