const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, path, options) {
  const { raw, body, contentType = true, origin = true, live = null } = options;
  const headers = {};
  if (origin) headers.origin = base;
  if (contentType || raw !== undefined || body !== undefined) headers["content-type"] = "application/json";
  const init = { signal: AbortSignal.timeout(5000), method: "POST", headers };
  if (raw !== undefined) init.body = raw;
  else if (body !== undefined) init.body = JSON.stringify(body);
  const response = await fetch(base + path, init);
  const data = await response.text();
  const responseBody = response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(data) : data;
  const row = { name };
  const question = path.indexOf("?");
  if (question === -1) {
    row.path = path;
  } else {
    row.path = path.slice(0, question);
    row.query = path.slice(question + 1);
  }
  if (raw !== undefined) row.body = raw;
  else if (body !== undefined) row.body = JSON.stringify(body);
  if (contentType) row.contentType = true;
  if (origin) row.origin = true;
  if (live !== null) row.live = live;
  row.status = response.status;
  row.response = responseBody;
  rows.push(row);
}
const createResponse = await fetch(base + sessions, {signal: AbortSignal.timeout(5000), method: "POST", headers: {"content-type": "application/json", origin: base}, body: JSON.stringify({sessionId: "steer-live", resourceId: "local"})});
const created = await createResponse.json();
if (createResponse.status !== 200) {
  throw new Error("steer-live create failed: " + createResponse.status + " " + JSON.stringify(created));
}
const liveResource = created.resourceId;
const route = (sessionId, action) => `${sessions}/${sessionId}/${action}`;
await record("steer_live_ok", route("steer-live", "steer"), { body: { message: "live steer" }, live: liveResource });
await record("steer_cold_thread_ok", route("steer-cold-thread", "steer"), { body: { message: "cold steer" } });
await record("follow_up_cold_thread_ok", route("steer-cold-thread", "follow-up"), { body: { message: "cold follow-up" } });
await record("follow_up_live_ok", route("steer-live", "follow-up"), { body: { message: "live follow-up" }, live: liveResource });
await record("steer_unstarted", route("steer-never-started", "steer"), { body: { message: "never started" } });
await record("follow_up_unstarted", route("steer-never-started", "follow-up"), { body: { message: "never started follow-up" } });
await record("steer_foreign_thread", route("steer-foreign-thread", "steer"), { body: { message: "foreign thread" } });
await record("steer_unknown_controller", "/api/agent-controller/other/sessions/steer-cold-thread/steer", { body: { message: "unknown controller" } });
await record("steer_missing_message", route("steer-cold-thread", "steer"), { body: { requestContext: {} } });
await record("steer_bad_message_type", route("steer-cold-thread", "steer"), { body: { message: 5 } });
await record("steer_ctx_bad", route("steer-cold-thread", "steer"), { body: { message: "x", requestContext: 5 } });
await record("steer_files_not_array", route("steer-cold-thread", "steer"), { body: { message: "x", files: "attachment" } });
await record("steer_files_item_missing", route("steer-cold-thread", "steer"), { body: { message: "x", files: [{ mediaType: "text/plain" }] } });
await record("steer_files_too_many", route("steer-cold-thread", "steer"), { body: { message: "x", files: Array.from({ length: 21 }, () => ({ data: "a", mediaType: "text/plain" })) } });
await record("steer_multi_issues", route("steer-cold-thread", "steer"), { body: { message: 5, requestContext: [], files: "f" } });
await record("steer_empty_body", route("steer-cold-thread", "steer"), { contentType: false, origin: false });
await record("steer_malformed_json", route("steer-cold-thread", "steer"), { raw: '{"message":"x"' });
await record("steer_token_garbage", route("steer-cold-thread", "steer"), { raw: "not json" });
await record("steer_unknown_field", route("steer-cold-thread", "steer"), { body: { message: "x", ignore: "synthetic" } });
await record("steer_oversize_413", route("steer-cold-thread", "steer"), { raw: "x".repeat(5 * 1024 * 1024) });
await record("steer_whitespace_body", route("steer-cold-thread", "steer"), { raw: "   " });
await record("steer_null_body", route("steer-cold-thread", "steer"), { raw: "null" });
await record("follow_up_malformed", route("steer-cold-thread", "follow-up"), { raw: '{"message":"x"' });
await record("steer_query_ignored", route("steer-cold-thread", "steer") + "?foo=bar", { body: { message: "x" } });
process.stdout.write(JSON.stringify(rows));