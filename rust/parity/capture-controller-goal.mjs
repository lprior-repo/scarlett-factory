const base = "http://127.0.0.1:4127";
const sessions = "/api/agent-controller/code/sessions";
const sessionId = "goal-parity";
const sessionUrl = `${sessions}/${sessionId}`;
const rows = [];

async function record(name, method, path, body) {
  const headers = { "content-type": "application/json" };
  const options = { method, headers };
  if (body !== undefined) {
    options.body = JSON.stringify(body);
  }
  const response = await fetch(base + path, options);
  const text = await response.text();
  let responseBody;
  try {
    responseBody = JSON.parse(text);
  } catch {
    responseBody = text;
  }
  rows.push({ name, status: response.status, body: responseBody });
}

async function recordGoal(name, method, body) {
  await record(name, method, `${sessionUrl}/goal`, body);
}

await record("get_goal_missing_session", "GET", "/api/agent-controller/code/sessions/goal-missing/goal");
await record("create_session", "POST", sessions, { sessionId, resourceId: "local", threadId: "goal-thread" });
await recordGoal("get_goal_empty", "GET");
await recordGoal("set_goal", "POST", { objective: "Build a working parity test" });
await recordGoal("get_goal_after_set", "GET");
await recordGoal("update_goal_status", "PUT", { status: "paused" });
await recordGoal("get_goal_paused", "GET");
await recordGoal("clear_goal", "DELETE");
await recordGoal("get_goal_after_clear", "GET");
await recordGoal("set_goal_with_options", "POST", { objective: "Build again", judgeModelId: "synthetic/judge", maxRuns: 3 });
await recordGoal("get_goal_with_options", "GET");
await recordGoal("update_goal_judge", "PUT", { judgeModelId: "synthetic/judge-v2" });
await recordGoal("get_goal_judge_updated", "GET");
await recordGoal("invalid_post_no_objective", "POST", { judgeModelId: "x" });
await recordGoal("invalid_put_bad_status", "PUT", { status: "invalid" });

process.stdout.write(JSON.stringify(rows));
