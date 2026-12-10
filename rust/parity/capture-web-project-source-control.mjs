const base = "http://127.0.0.1:4127";
const projects = "/web/factory/projects";
const linked = "5c000000-0000-4000-8000-0000000000c1";
const bare = "5c000000-0000-4000-8000-0000000000c2";
const githubConnection = "5c000000-0000-4000-8000-0000000000d1";
const gitlabConnection = "5c000000-0000-4000-8000-0000000000d2";
const rows = [];
async function send(name, method, path, data, headers) {
  const response = await fetch(base + path, {
    method,
    signal: AbortSignal.timeout(20000),
    headers: {"content-type": "application/json", origin: base, ...headers},
    body: data === undefined ? undefined : typeof data === "string" ? data : JSON.stringify(data),
  });
  const text = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(text) : text;
  const responseHeaders = Object.fromEntries(["content-type", "vary"].map((key) => [key, response.headers.get(key)]));
  rows.push({name, status: response.status, headers: responseHeaders, body});
}
const uuid = (n) => `5c000000-0000-4000-8000-0000000000${n.slice(-2)}`;

await send("parked_valid_seeded", "POST", "/web/user-sessions/sc-fixture-session-local/parked-approval", {decision: "approve"});
await send("parked_invalid_body", "POST", "/web/user-sessions/sc-fixture-session-local/parked-approval", {});
await send("parked_unknown_session", "POST", "/web/user-sessions/no-such-session/parked-approval", {decision: "approve"});
await send("parked_with_tool_call_id", "POST", "/web/user-sessions/sc-fixture-session-local/parked-approval", {decision: "approve", toolCallId: "call_x"});
await send("parked_decline_reason", "POST", "/web/user-sessions/sc-fixture-session-local/parked-approval", {decision: "decline", reason: "no"});
await send("parked_bad_decision", "POST", "/web/user-sessions/sc-fixture-session-local/parked-approval", {decision: "maybe"});
await send("parked_extra_key", "POST", "/web/user-sessions/sc-fixture-session-local/parked-approval", {decision: "approve", extra: 1});

await send("connection_unknown_project", "POST", `${projects}/${uuid("00c9")}/source-control-connections`, {integrationId: "github", installationId: "5c000000-0000-4000-8000-0000000000a1"});
await send("connection_invalid_project_id", "POST", `${projects}/not-a-uuid/source-control-connections`, {integrationId: "github", installationId: "5c000000-0000-4000-8000-0000000000a1"});
await send("connection_malformed_body", "POST", `${projects}/${bare}/source-control-connections`, "{");
await send("connection_missing_installation", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "github"});
await send("connection_non_string_integration", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: 4, installationId: "5c000000-0000-4000-8000-0000000000a1"});
await send("connection_blank_integration", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "  ", installationId: "5c000000-0000-4000-8000-0000000000a1"});
await send("connection_invalid_installation_uuid", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "github", installationId: "abc"});
await send("connection_unknown_integration", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "bitbucket", installationId: "5c000000-0000-4000-8000-0000000000a1"});
await send("connection_foreign_installation", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "github", installationId: "5c000000-0000-4000-8000-0000000000a3"});
await send("connection_wrong_integration_installation", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "github", installationId: "5c000000-0000-4000-8000-0000000000a2"});
await send("connection_null_body", "POST", `${projects}/${bare}/source-control-connections`, "null");
await send("connection_array_body", "POST", `${projects}/${bare}/source-control-connections`, "[]");
await send("connection_created", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: " github ", installationId: "5c000000-0000-4000-8000-0000000000a1"});
await send("connection_created_duplicate", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "github", installationId: "5c000000-0000-4000-8000-0000000000a1"});
await send("connection_bad_origin", "POST", `${projects}/${bare}/source-control-connections`, {integrationId: "gitlab", installationId: "5c000000-0000-4000-8000-0000000000a2"}, {origin: "http://evil.example"});

await send("repository_unknown_connection", "POST", `${projects}/${linked}/source-control-connections/${uuid("00d9")}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2"});
await send("repository_invalid_connection_id", "POST", `${projects}/${linked}/source-control-connections/nope/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2"});
await send("connection_delete_invalid_id", "DELETE", `${projects}/${linked}/source-control-connections/nope`);
await send("connection_delete_unknown", "DELETE", `${projects}/${linked}/source-control-connections/${uuid("00d9")}`);
await send("connection_delete_foreign_project", "DELETE", `${projects}/${bare}/source-control-connections/${githubConnection}`);
await send("connection_delete_foreign_project_id", "DELETE", `${projects}/${uuid("00c3")}/source-control-connections/${githubConnection}`);

await send("repository_link_malformed_body", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, "{");
await send("repository_link_empty_object", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {});
await send("repository_link_unknown_repository", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: uuid("00b9")});
await send("repository_link_invalid_repository_uuid", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "abc"});
await send("repository_link_other_installation", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b3"});
await send("repository_link_foreign_repository", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b4"});
await send("repository_link_branch_too_long", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2", branch: "x".repeat(256)});
await send("repository_link_setup_too_long", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2", setupCommand: "x".repeat(2001)});
await send("repository_link_control_character", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2", teardownCommand: "a\u0000b"});
await send("repository_link_non_string_branch", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2", branch: 7});
await send("repository_link_select_intake_non_boolean", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2", selectIntake: "yes"});
await send("repository_link_bad_origin", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2"}, {origin: "http://evil.example"});
await send("repository_link_created", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2", branch: " feat/x ", setupCommand: "  npm ci ", teardownCommand: "", selectIntake: true});
await send("repository_link_duplicate", "POST", `${projects}/${linked}/source-control-connections/${githubConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b2"});
await send("repository_link_created_gitlab", "POST", `${projects}/${linked}/source-control-connections/${gitlabConnection}/repositories`, {repositoryId: "5c000000-0000-4000-8000-0000000000b3", branch: null, setupCommand: null, teardownCommand: null, selectIntake: false});

await send("repository_patch_unknown", "PATCH", `${projects}/${linked}/repositories/${uuid("00e9")}`, {branch: "x"});
await send("repository_patch_invalid_id", "PATCH", `${projects}/${linked}/repositories/nope`, {branch: "x"});
await send("repository_patch_malformed_body", "PATCH", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`, "{");
await send("repository_patch_empty_object", "PATCH", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`, {});
await send("repository_patch_invalid_branch", "PATCH", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`, {branch: "x".repeat(256)});
await send("repository_patch_bad_origin", "PATCH", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`, {branch: "x"}, {origin: "http://evil.example"});
await send("repository_patch_wrong_project", "PATCH", `${projects}/${bare}/repositories/5c000000-0000-4000-8000-0000000000e1`, {branch: "x"});
await send("repository_patch_updated", "PATCH", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`, {branch: " feat/patched ", setupCommand: "make patched", teardownCommand: null});

await send("repository_delete_unknown", "DELETE", `${projects}/${linked}/repositories/${uuid("00e9")}`);
await send("repository_delete_invalid_id", "DELETE", `${projects}/${linked}/repositories/nope`);
await send("repository_delete_bad_origin", "DELETE", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`, undefined, {origin: "http://evil.example"});
await send("repository_delete_wrong_project", "DELETE", `${projects}/${bare}/repositories/5c000000-0000-4000-8000-0000000000e1`);
await send("repository_delete_with_session", "DELETE", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`);
await send("repository_delete_repeat", "DELETE", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e1`);
await send("repository_delete_gitlab", "DELETE", `${projects}/${linked}/repositories/5c000000-0000-4000-8000-0000000000e2`);

await send("connection_delete_with_links", "DELETE", `${projects}/${linked}/source-control-connections/${githubConnection}`);
await send("connection_delete_repeat", "DELETE", `${projects}/${linked}/source-control-connections/${githubConnection}`);
await send("connection_list_after", "GET", `${projects}/${linked}/source-control-connections`);
process.stdout.write(JSON.stringify(rows));
