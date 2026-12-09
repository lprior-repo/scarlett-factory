const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const rows = [];
async function record(name, path, body, project = (value) => value) {
  const response = await fetch(base + path, {signal:AbortSignal.timeout(5000), ...(body === undefined ? {} : {method:"POST",headers:{"content-type":"application/json",origin:base},body:JSON.stringify(body)})});
  const data = await response.text();
  const responseBody = response.headers.get("content-type")?.startsWith("application/json") ? JSON.parse(data) : data;
  rows.push({name, status:response.status, body:project(responseBody)});
}
await record("cold_state", sessions+"/lifecycle-missing/state");
await record("create_explicit", sessions, {sessionId:"lifecycle-host",resourceId:"local",threadId:"lifecycle-first",tags:{team:"synthetic",currentModeId:"ignored",ownerId:"ignored"}});
await record("idempotent_host", sessions, {sessionId:"lifecycle-host"});
await record("explicit_state", sessions+"/lifecycle-host/state");
await record("explicit_resource", sessions+"/lifecycle-host/resource");
await record("switch_exact_thread", sessions, {sessionId:"lifecycle-host",threadId:"lifecycle-second"});
await record("resume_by_thread", sessions, {sessionId:"lifecycle-first"});
await record("reuse_resource", sessions, {resourceId:"local"});
await record("mismatched_resource", sessions, {sessionId:"lifecycle-host",resourceId:"foreign-synthetic"});
await record("unauthorized_explicit_resource", sessions, {sessionId:"lifecycle-other",resourceId:"foreign-synthetic"});
await record("malformed_fields", sessions, {sessionId:5,resourceId:false,threadId:[],tags:{team:5}});
await record("body_scope_removed", sessions, {resourceId:"local",sessionScope:"retired"});
await record("query_scope_removed", sessions+"?sessionScope=retired", {resourceId:"local"});
await record("missing_ids", sessions, {threadId:"synthetic"});
await record("collision_foreign_thread", sessions, {sessionId:"lifecycle-collision",resourceId:"local",threadId:"lifecycle-foreign-thread"});
await record("session_only_new_resource", sessions, {sessionId:"lifecycle-new",threadId:"lifecycle-new-thread"});
await record("existing_own_thread_keeps_tags", sessions, {sessionId:"lifecycle-host",threadId:"lifecycle-first",tags:{team:"different"}});
await record("empty_session_id", sessions, {sessionId:"",resourceId:"local",threadId:"lifecycle-empty-session"});
await record("empty_resource_id", sessions, {resourceId:"",threadId:"lifecycle-empty-resource"});
await record("non_object_tags", sessions, {resourceId:"local",tags:["synthetic"]});
await record("unknown_fields", sessions, {resourceId:"local",ignore:"synthetic"});
await record("both_scopes", sessions+"?sessionScope=retired", {resourceId:"local",sessionScope:null});
await record("bad_body_and_foreign_resource", sessions, {resourceId:"foreign-synthetic",threadId:[]});
if (process.argv[2] === "thread-lists") {
  const withoutDates = (value) => ({
    ...value,
    ...(Array.isArray(value.threads) && {threads:value.threads.map(({createdAt, updatedAt, ...thread}) => thread)}),
  });
  await record("aliased_thread_list", sessions+"/lifecycle-host/threads", undefined, withoutDates);
  await record("resource_thread_list", sessions+"/local/threads", undefined, withoutDates);
  await record("foreign_thread_list", sessions+"/lifecycle-foreign-thread/threads", undefined);
}
process.stdout.write(JSON.stringify(rows));
