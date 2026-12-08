// Local-only capture of the shipped GitLab SDK's request targets and redirect behavior.
// Binds loopback listeners only. Logs whether private-token matches a synthetic marker, never the header value.
// Usage: SDK=<path to @mastra/factory dist/integrations/gitlab/api.js> node gitlab-sdk-local-capture.mjs
import http from "node:http";
import { pathToFileURL } from "node:url";

const sdk = await import(pathToFileURL(process.env.SDK).href);
const SYNTHETIC_MARKER = "synthetic-marker-7f3a";
const seenSame = [];
const seenCross = [];

function describe(req) {
  const header = req.headers["private-token"];
  const presence = header === undefined ? "private-token absent" : header === SYNTHETIC_MARKER ? "private-token matches synthetic marker" : "private-token differs from synthetic marker";
  return `${req.url} [${presence}]`;
}

const cross = http.createServer((req, res) => {
  seenCross.push(describe(req));
  res.writeHead(200, { "content-type": "application/json" });
  res.end("{}");
});
await new Promise((resolve) => cross.listen(0, "127.0.0.2", resolve));
const crossOrigin = `http://127.0.0.2:${cross.address().port}`;

const same = http.createServer((req, res) => {
  seenSame.push(describe(req));
  if (req.url.startsWith("/redir-same")) {
    res.writeHead(302, { location: "/api/v4/user" });
    return res.end();
  }
  if (req.url.startsWith("/redir-cross")) {
    res.writeHead(302, { location: `${crossOrigin}/api/v4/user` });
    return res.end();
  }
  if (req.url.startsWith("/redir-bad")) {
    res.writeHead(302, { location: "http://[bad" });
    return res.end();
  }
  if (req.url.startsWith("/loop")) {
    res.writeHead(302, { location: "/loopx" });
    return res.end();
  }
  res.writeHead(200, { "content-type": "application/json" });
  res.end("{}");
});
await new Promise((resolve) => same.listen(0, "127.0.0.1", resolve));
const port = same.address().port;

const cases = [
  ["plain", `http://127.0.0.1:${port}`],
  ["trailing-slash", `http://127.0.0.1:${port}/`],
  ["base-prefix", `http://127.0.0.1:${port}/gl/`],
  ["empty-query", `http://127.0.0.1:${port}/?`],
  ["empty-fragment", `http://127.0.0.1:${port}/#`],
  ["triple-slash-space", `http://127.0.0.1:${port}/base///%20`],
  ["redirect-same", `http://127.0.0.1:${port}/redir-same`],
  ["redirect-cross", `http://127.0.0.1:${port}/redir-cross`],
  ["redirect-bad", `http://127.0.0.1:${port}/redir-bad`],
  ["redirect-loop", `http://127.0.0.1:${port}/loop`],
];

const out = {};
for (const [name, baseUrl] of cases) {
  seenSame.length = 0;
  seenCross.length = 0;
  let result;
  try {
    const client = new sdk.GitLabApiClient({ baseUrl, accessToken: SYNTHETIC_MARKER });
    result = { ok: true, value: await client.getCurrentUser() };
  } catch (error) {
    result = { ok: false, message: error.message, status: error.status ?? null };
  }
  let projects;
  try {
    const client = new sdk.GitLabApiClient({ baseUrl, accessToken: SYNTHETIC_MARKER });
    await client.listProjects({ page: 2 });
    projects = { ok: true };
  } catch (error) {
    projects = { ok: false, message: error.message };
  }
  out[name] = {
    requestTargets: [...seenSame],
    crossOriginTargets: [...seenCross],
    result,
    projects,
  };
}

same.close();
cross.close();
console.log(JSON.stringify(out, null, 2));
