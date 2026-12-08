// Loopback GitLab API stub for the webhook-ingress recorder. Serves only the calls the
// shipped GitLab webhook path makes (/api/v4/user, /api/v4/projects/:id, and
// /api/v4/projects/:id/members/all) and logs each request (no token values) as JSONL.
import { createServer } from "node:http";
import { appendFileSync } from "node:fs";

const port = Number(process.env.STUB_PORT);
const logPath = process.env.STUB_LOG;
const members = {
	"octocat": [{ username: "octocat", access_level: 30, state: "active" }],
	"owner-user": [{ username: "owner-user", access_level: 40, state: "active" }],
	"guest-user": [{ username: "guest-user", access_level: 10, state: "active" }],
	"blocked-user": [{ username: "blocked-user", access_level: 50, state: "blocked" }],
	"slow-user": [{ username: "slow-user", access_level: 30, state: "active" }],
};
const send = (res, status, body) => {
	res.writeHead(status, { "content-type": "application/json" });
	res.end(JSON.stringify(body));
};
const server = createServer((req, res) => {
	const url = new URL(req.url, "http://127.0.0.1");
	appendFileSync(logPath, `${JSON.stringify({
		method: req.method,
		path: url.pathname,
		query: Object.fromEntries(url.searchParams),
		hasPrivateToken: req.headers["private-token"] !== undefined,
	})}\n`);
	if (req.method === "GET" && url.pathname === "/api/v4/user") {
		return send(res, 200, { id: 1001, username: "oracle-bot", name: "oracle bot" });
	}
	if (req.method === "GET" && url.pathname === "/api/v4/projects/77") {
		return send(res, 200, { id: 77, path_with_namespace: "octo/repo", path: "repo", web_url: `http://127.0.0.1:${port}/octo/repo` });
	}
	const membersMatch = url.pathname === "/api/v4/projects/77/members/all";
	if (req.method === "GET" && membersMatch) {
		const query = (url.searchParams.get("query") ?? "").toLowerCase();
		if (query === "forbidden-user") return send(res, 403, { message: "403 Forbidden" });
		if (query === "missing-user") return send(res, 404, { message: "404 Not Found" });
		if (query === "flaky-user") return send(res, 500, { message: "500 Internal" });
		if (query === "slow-user") {
			// Answer after the webhook's 5s membership race has expired: must fail closed.
			return setTimeout(() => send(res, 200, members["slow-user"]), 6000);
		}
		return send(res, 200, members[query] ?? []);
	}
	return send(res, 404, { message: "404 Not Found" });
});
server.listen(port, "127.0.0.1");
