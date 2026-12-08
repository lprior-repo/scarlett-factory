import http from "node:http";
import { pathToFileURL } from "node:url";
const sdk = await import(pathToFileURL(process.env.SDK).href);
const seen = [];
const server = http.createServer((req, res) => {
  seen.push(req.url + (req.headers["private-token"] ? " [private-token sent: " + req.headers["private-token"] + "]" : " [no private-token]"));
  if (req.url.startsWith("/redir-same")) { res.writeHead(302, { location: "/api/v4/user" }); return res.end(); }
  if (req.url.startsWith("/redir-cross")) { res.writeHead(302, { location: "http://127.0.0.2:" + server.address().port + "/api/v4/user" }); return res.end(); }
  if (req.url.startsWith("/redir-bad")) { res.writeHead(302, { location: "http://[bad" }); return res.end(); }
  if (req.url.startsWith("/loop")) { res.writeHead(302, { location: "/loop" + "x" }); return res.end(); }
  res.writeHead(200, { "content-type": "application/json" }); res.end("{}");
});
await new Promise(r => server.listen(0, "0.0.0.0", r));
const port = server.address().port;
const bases = [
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
const http2 = http;
for (const [name, baseUrl] of bases) {
  seen.length = 0;
  let result;
  try {
    const c = new sdk.GitLabApiClient({ baseUrl, accessToken: "tok" });
    const v = await c.getCurrentUser();
    result = { ok: true, value: v };
  } catch (e) { result = { ok: false, message: e.message, status: e.status ?? null }; }
  let projects;
  try {
    const c2 = new sdk.GitLabApiClient({ baseUrl, accessToken: "tok" });
    await c2.listProjects({ page: 2 });
    projects = { ok: true };
  } catch (e) { projects = { ok: false, message: e.message }; }
  out[name] = { requestTargets: name === "redirect-loop" ? [seen.length, seen.at(-1), seen[0]] : [...seen], result, projects };
}
server.close();
console.log(JSON.stringify(out, null, 2));
