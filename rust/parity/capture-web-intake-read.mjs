const base = "http://127.0.0.1:4127";
const rows = [];
const selected = ["content-type", "vary", "access-control-allow-origin"];
async function record(name, path, origin = base) {
  const response = await fetch(base + path, {signal: AbortSignal.timeout(25000), headers: {origin}});
  const data = await response.text();
  const contentType = response.headers.get("content-type") ?? "";
  const body = contentType.startsWith("application/json") ? JSON.parse(data) : data;
  const headers = Object.fromEntries(selected.map((key) => [key, response.headers.get(key)]));
  rows.push({name, status: response.status, headers, body});
}
const cursor = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
const sources = "/web/intake/sources";
const items = "/web/intake/items";
const stage = process.env.STAGE ?? "github";
if (stage === "github") {
  await record("items_foreign_origin_invalid_cursor", items + "?cursor=not-base64-json", "https://example.com");
  await record("sources_foreign_origin", sources, "http://localhost.invalid");
  await record("items_invalid_cursor_text", items + "?cursor=not-base64-json");
  await record("items_invalid_cursor_array", items + "?cursor=" + cursor(["github"]));
  await record("items_invalid_cursor_number_value", items + "?cursor=" + cursor({github: 2}));
  await record("items_cursor_padded", items + "?cursor=" + cursor({github: 1}) + "=");
  await record("items_cursor_junk_char", items + "?cursor=!!" + cursor({github: 1}) + "*");
  await record("items_cursor_trailing_garbage", items + "?cursor=" + cursor({github: 1}) + "x");
  await record("items_invalid_cursor_empty_key", items + "?cursor=" + cursor({"": "2"}));
  await record("items_empty_cursor", items + "?cursor=");
  await record("items_page_one", items);
  await record("sources_all", sources);
  await record("sources_github", sources + "?integrationId=github");
  await record("sources_not_installed", sources + "?integrationId=not-installed");
  await record("sources_repeated_first_wins", sources + "?integrationId=missing&integrationId=github");
  await record("sources_encoded", sources + "?integration%49d=github");
  await record("sources_empty_filter", sources + "?integrationId=");
  await record("items_unknown_integration_cursor", items + "?cursor=" + cursor({linear: "2"}));
  await record("items_github_page_two", items + "?cursor=" + cursor({github: "2"}));
  await record("items_github_page_three", items + "?cursor=" + cursor({github: "3"}));
  await record("items_github_cursor_non_numeric", items + "?cursor=" + cursor({github: "abc"}));
  await record("items_github_cursor_zero", items + "?cursor=" + cursor({github: "0"}));
  await record("items_github_cursor_float", items + "?cursor=" + cursor({github: "1.5"}));
  await record("items_github_cursor_huge", items + "?cursor=" + cursor({github: "99999999999999999999"}));
  await record("items_cursor_and_unknown_param", items + "?unrecognized=1&cursor=" + cursor({github: "9"}));
}
if (stage === "both") {
  await record("sources_all", sources);
  await record("sources_gitlab", sources + "?integrationId=gitlab");
  await record("items_page_one", items);
  await record("items_gitlab_source_two", items + "?cursor=" + cursor({gitlab: cursor({source: 1, page: 1})}));
  await record("items_gitlab_page_two", items + "?cursor=" + cursor({gitlab: cursor({source: 0, page: 2})}));
  await record("items_gitlab_beyond_last", items + "?cursor=" + cursor({gitlab: cursor({source: 5, page: 1})}));
  await record("items_gitlab_invalid_inner_cursor", items + "?cursor=" + cursor({gitlab: cursor({source: -1, page: 1})}));
  await record("items_gitlab_empty_inner_cursor", items + "?cursor=" + cursor({gitlab: ""}));
  await record("items_gitlab_missing_project", items + "?cursor=" + cursor({gitlab: cursor({source: 2, page: 1})}));
  await record("items_both_cursors", items + "?cursor=" + cursor({gitlab: cursor({source: 1, page: 1}), github: "2"}));
}
if (stage === "failing") {
  await record("items_provider_forbidden", items);
  await record("items_provider_forbidden_page_two", items + "?cursor=" + cursor({github: "2"}));
  await record("sources_with_failing_items", sources);
}
if (stage === "failing2") {
  await record("items_provider_missing", items);
  await record("items_provider_missing_with_cursor", items + "?cursor=" + cursor({github: "9"}));
}
if (stage === "off") {
  await record("sources_all", sources);
  await record("items_page_one", items);
  await record("items_with_cursor", items + "?cursor=" + cursor({github: "2"}));
}
process.stdout.write(JSON.stringify(rows));
