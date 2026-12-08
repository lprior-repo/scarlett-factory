// Runs only in the oracle's private namespace. The real SDK endpoint and TLS
// validation stay intact; no test routing code is linked into the Rust app.
import { appendFileSync, readFileSync } from 'node:fs';
import { request } from 'node:http';
import { createServer } from 'node:https';
import { pipeline } from 'node:stream';

const [key, cert, capture] = process.argv.slice(2);
const hosts = new Set(['api.openai.com', 'api.anthropic.com', 'provider.test']);

createServer({ key: readFileSync(key), cert: readFileSync(cert) }, (req, res) => {
  const host = req.headers.host;
  if (!hosts.has(host) || host !== req.socket.servername) {
    res.writeHead(421).end();
    return;
  }
  if (req.method === 'POST') {
    const { authorization, 'x-api-key': apiKey, 'anthropic-version': anthropicVersion } = req.headers;
    appendFileSync(capture, JSON.stringify({ host, path: req.url, authorization, apiKey, anthropicVersion }) + '\n');
  }
  const upstream = request({
    hostname: '127.0.0.1', port: 4131, method: req.method, path: req.url, headers: req.headers,
  }, reply => {
    res.writeHead(reply.statusCode, reply.headers);
    pipeline(reply, res, () => {});
  });
  upstream.on('error', error => res.destroy(error));
  pipeline(req, upstream, () => {});
}).listen(443, '127.0.0.1');
