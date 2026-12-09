import assert from "node:assert/strict";

const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
const phase = process.argv[2] ?? "first";

async function call(method, path, body, headers = {}) {
  const raw = typeof body === "string" ? body : body === undefined ? null : JSON.stringify(body);
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(10_000),
    headers: raw === null ? headers : { ...headers, "content-type": "application/json", origin: base },
    ...(raw === null ? {} : { body: raw }),
  });
  const text = await response.text();
  const type = response.headers.get("content-type") ?? "";
  const parsed = type.startsWith("application/json") ? JSON.parse(text) : null;
  return {
    status: response.status,
    keys: parsed && typeof parsed === "object" ? Object.keys(parsed) : null,
    body: parsed ?? text,
  };
}

async function record(name, method, path, body, headers) {
  rows.push({ name, method, path, ...(await call(method, path, body, headers)) });
}

const put = (name, id, kind, body, headers) =>
  record(name, "PUT", `${sessions}/${id}/permissions/${kind}`, body, headers);
const get = (name, id) => record(name, "GET", `${sessions}/${id}/permissions`);

if (phase === "first") {
  const created = await call("POST", sessions, { sessionId: "perm-write-live", resourceId: "local", threadId: "perm-write-live" });
  rows.push({ name: "create_live", method: "POST", path: sessions, ...created });
  await put("put_tool_live", "perm-write-live", "tool", { toolName: "factory_list_work_items", policy: "allow" });
  await get("get_after_tool", "perm-write-live");
  await put("put_category_live", "perm-write-live", "category", { category: "mcp", policy: "deny" });
  await get("get_after_category", "perm-write-live");
  await put("put_tool_overwrite_live", "perm-write-live", "tool", { toolName: "factory_list_work_items", policy: "deny" });
  await get("get_after_tool_overwrite", "perm-write-live");
  await put("put_category_overwrite_live", "perm-write-live", "category", { category: "mcp", policy: "allow" });
  await get("get_after_category_overwrite", "perm-write-live");
  await put("put_tool_cold", "perm-write-cold", "tool", { toolName: "beta_tool", policy: "deny" });
  await get("get_after_cold", "perm-write-cold");
  await put("put_category_cold", "perm-write-cold", "category", { category: "read", policy: "allow" });
  await get("get_after_cold_category", "perm-write-cold");
  await put("put_tool_project", "perm-write-project", "tool", { toolName: "factory_create_work_item", policy: "deny" });
  await get("get_after_project", "perm-write-project");
} else if (phase === "native") {
  const created = await call("POST", sessions, { sessionId: "perm-write-live", resourceId: "local", threadId: "perm-write-live" });
  rows.push({ name: "create_live", method: "POST", path: sessions, ...created });
  await put("put_tool_live", "perm-write-live", "tool", { toolName: "factory_list_work_items", policy: "allow" });
  await put("put_category_live", "perm-write-live", "category", { category: "mcp", policy: "deny" });
  await put("put_tool_overwrite_live", "perm-write-live", "tool", { toolName: "factory_list_work_items", policy: "deny" });
  await get("get_after_tool_overwrite", "perm-write-live");
  await put("put_category_overwrite_live", "perm-write-live", "category", { category: "mcp", policy: "allow" });
  await get("get_after_category_overwrite", "perm-write-live");
  await put("put_tool_cold", "perm-write-cold", "tool", { toolName: "beta_tool", policy: "deny" });
  await put("put_category_cold", "perm-write-cold", "category", { category: "read", policy: "allow" });
  await put("put_tool_project", "perm-write-project", "tool", { toolName: "factory_create_work_item", policy: "deny" });
} else if (phase === "restarted") {
  await put("restarted_put_tool_cold", "perm-write-cold", "tool", { toolName: "gamma_tool", policy: "ask" });
  await get("restarted_get_after_cold", "perm-write-cold");
}

const shared = [
  ["put_tool_invalid_type", "tool", { toolName: 123, policy: "allow" }],
  ["put_tool_invalid_policy", "tool", { toolName: "factory_list_work_items", policy: "bogus" }],
  ["put_category_invalid_category", "category", { category: "bogus", policy: "deny" }],
  ["put_category_missing_policy", "category", { category: "read" }],
  ["put_tool_missing_session", "tool", { toolName: "factory_list_work_items", policy: "allow" }],
  ["put_tool_unreachable", "tool", { toolName: "factory_list_work_items", policy: "allow" }],
  ["put_tool_unknown_controller", "tool", { toolName: "factory_list_work_items", policy: "allow" }],
  ["put_tool_foreign_origin", "tool", { toolName: "factory_list_work_items", policy: "allow" }],
  ["put_tool_removed_scope", "tool", { toolName: "factory_list_work_items", policy: "allow" }],
  ["put_tool_encoded_session", "tool", { toolName: "factory_list_work_items", policy: "allow" }],
  ["put_tool_malformed_json", "tool", '{"toolName": '],
  ["put_category_malformed_json", "category", "{bad"],
  ["put_tool_malformed_removed_scope", "tool", "{"],
  ["put_tool_missing_toolname", "tool", { policy: "allow" }],
  ["put_category_removed_scope", "category", { category: "read", policy: "allow" }],
];
if (phase !== "restarted") {
  for (const [name, kind, body] of shared) {
    const id = name === "put_tool_missing_session" ? "missing-session"
      : name === "put_tool_unreachable" ? "perm-write-unreachable"
      : name === "put_tool_encoded_session" ? "perm-write%2Dcold"
      : "perm-write-live";
    const headers = name === "put_tool_foreign_origin" ? { origin: "https://foreign.example" } : {};
    const suffix = name === "put_tool_removed_scope" || name === "put_tool_malformed_removed_scope"
      || name === "put_category_removed_scope" ? "?sessionScope=legacy" : "";
    const path = name === "put_tool_unknown_controller"
      ? `${sessions.replace("/code/", "/unknown/")}/${id}/permissions/${kind}${suffix}`
      : `${sessions}/${id}/permissions/${kind}${suffix}`;
    rows.push({ name, method: "PUT", path, ...(await call("PUT", path, body, headers)) });
  }
  rows.push({
    name: "put_tool_no_body",
    method: "PUT",
    path: `${sessions}/perm-write-live/permissions/tool`,
    ...(await call("PUT", `${sessions}/perm-write-live/permissions/tool`, undefined, {})),
  });
}

process.stdout.write(JSON.stringify({ phase, rows }));