const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, path) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000)});
  const text = await response.text();
  const json = response.headers.get("content-type")?.startsWith("application/json");
  rows.push({name, status: response.status, contentType: response.headers.get("content-type"),
    body: json ? JSON.parse(text) : text, raw: json ? null : text});
}
const ids = ["full", "plain", "empty-chunks", "string-chunks", "resource", "foreign", "no-record", "absent", "retired"];
for (const id of ids) {
  await record("om_" + id, `${sessions}/om-read-glm-${id}/om`);
}
await record("om_other_thread_record", `${sessions}/om-read-glm-other/om`);
await record("om_empty_session", `${sessions}//om`);
await record("om_unknown_controller", "/api/agent-controller/unknown/sessions/om-read-glm-full/om");
await record("om_removed_scope", `${sessions}/om-read-glm-full/om?sessionScope=retired`);
await record("om_no_origin", `${sessions}/om-read-glm-no-origin/om`);
process.stdout.write(JSON.stringify(rows));
