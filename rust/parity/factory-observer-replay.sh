observer_inputs() {
  ORACLE_INPUTS=$LAB/observe-inputs.jsonl
  FAKE_PROVIDER_SCRIPT=$LAB/observe-script.json
  jq -nc '
    def providers: "openai/gpt-4o-mini", "anthropic/claude-sonnet-4-5";
    def turn($model;$first):
      ($model | split("/")[0]) as $thread |
      {name:($thread + if $first then "-observe" else "-continue" end),
       method:"POST",path:"/api/agents/code-agent/stream",headers:{"content-type":"application/json"},
       body:({model:$model,activeTools:[],memory:{thread:$thread,resource:"local"},
         messages:[{role:"user",id:($thread + if $first then "-source" else "-resume" end),
           content:(if $first then "the " * 85000 else "Continue the task." end)}]}|tojson)};
    (providers as $model | turn($model;true)), {name:"observer-restart"},
    (providers as $model | ($model|split("/")[0]) as $thread |
      ({name:($thread+"-thread"),method:"GET",path:("/api/memory/threads/"+$thread+"?resourceId=local")}),
      ({name:($thread+"-messages"),method:"GET",path:("/api/memory/threads/"+$thread+"/messages?resourceId=local")}),
      turn($model;false))' >"$ORACLE_INPUTS"
  jq -nc '
    def observation: {kind:"text",text:"<observations>\n- The project tracks a single test card.\n</observations>\n<current-task>Track the test card.</current-task>"};
    def answer: {kind:"text",text:"I am tracking the card."};
    [observation,answer,observation,answer,answer,answer]' >"$FAKE_PROVIDER_SCRIPT"
}

observer_seed_tools() {
  psql "$database_url" -Xq -v ON_ERROR_STOP=1 <<'SQL'
INSERT INTO mastra_threads (id,"resourceId",title,"createdAt","updatedAt")
SELECT id,'local','Test card',now(),now() FROM (VALUES ('openai'),('anthropic')) AS t(id);
INSERT INTO mastra_messages (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId")
SELECT id||'-prior',id,'{"format":2,"parts":[{"type":"tool-invocation","toolInvocation":{"state":"result","toolCallId":"call_lookup","toolName":"lookup","args":{"card":"test"},"result":"Ready for review."}}]}','assistant','v2',now()-interval '30 seconds',now()-interval '30 seconds','local'
FROM mastra_threads WHERE id IN ('openai','anthropic');
SQL
}

observer_check() {
  psql "$database_url" -XqAt -v ON_ERROR_STOP=1 >"$LAB/$1.observer.jsonl" <<'SQL'
SELECT json_build_object('thread', "threadId", 'observations', "activeObservations",
  'tokens', "observationTokenCount", 'ids', "observedMessageIds",
  'cursor', t.metadata #>> '{mastra,om,lastObservedMessageCursor,id}',
  'source', m.id, 'sameTime', m."createdAtZ" = om."lastObservedAtZ")
FROM mastra_observational_memory om
JOIN mastra_threads t ON t.id = om."threadId" AND t."resourceId" = om."resourceId"
LEFT JOIN mastra_messages m ON m.thread_id = t.id AND m."resourceId" = t."resourceId" AND m.id = t.id || '-source'
WHERE "threadId" IN ('openai','anthropic') ORDER BY "threadId";
SQL
}

observer_compare() {
  local file="$LAB/$1"
  jq -es --arg mode "$STREAM_OBSERVER_ORACLE" --slurpfile db "$file.observer.jsonl" '
    def events: .body | split("\n") | map(select(startswith("data: {")) | .[6:] | fromjson);
    . as $runs | length == 8 and ($db|map(.thread)) == ["anthropic","openai"] and
    all($db[];
      . as $row | .source == (.thread+"-source") and .ids == (if $mode=="tools" then [(.thread+"-prior"),.source] else [.source] end) and .sameTime and
      .cursor == .source and .tokens > 0 and
      (.observations | test("^<observation-group id=\"[0-9a-f]{16}\" range=\"" + $row.ids[0] + ":" + $row.source + "\">\n- The project tracks a single test card.\n</observation-group>$")) and
      ([$runs[] | select(.name == ($row.thread+"-observe")) | events[] |
        select(.type == "data-om-observation-end") | .data.durationMs] | length==1 and (.[0]|type)=="number" and .[0]>=0) and
      ([$runs[] | select(.name == ($row.thread+"-observe") or .name == ($row.thread+"-continue")) |
        events[] | select(.type == "data-om-status") | .data.windows.active.observations.tokens] == [$row.tokens,$row.tokens]))
  ' "$file.jsonl" >/dev/null || { echo "$1 observation cursor or token count mismatch" >&2; return 1; }
  sed -E 's/("durationMs":|\\\"durationMs\\\":)[0-9]+/\10/g; s/(\\"observations\\":\{\\"threshold\\":40000,\\"tokens\\":)[0-9]+/\10/g' "$file.normalized.jsonl" >"$file.compared"
  mv "$file.compared" "$file.normalized.jsonl"
  jq -sc --arg mode "$STREAM_OBSERVER_ORACLE" --slurpfile db "$file.observer.jsonl" --slurpfile runs "$file.jsonl" '
    ($runs[] | select(.name=="openai-messages") | .body.messages[-1].content.parts[] |
      select(.type=="text") | .providerMetadata.openai.itemId) as $item |
    if ($item|test("^msg_[a-f0-9]{20}$")) and (.[4].body.input | map(select(.type=="item_reference")) == [{type:"item_reference",id:$item}])
    then .[4].body.input |= map(if .type=="item_reference" then .id="<saved-item>" else . end)
    else error("follow-up did not reference the stored OpenAI item") end |
    if length!=6 then error("expected two observer and four main calls") else . end |
    to_entries[] | .key as $i | .value |
    if $i==0 or $i==2 then
      (if .body.messages then .body.messages[0].content else .body.input[1].content end) |=
        (if (.[1].text | test("^[A-Z][a-z]{2} [0-9]+ [0-9]{4}:\n(User|Tool Call lookup) \\([0-9]+:[0-9]{2} [AP]M\\): "))
         then .[1:-1] |= map(.text |= (sub("^[A-Z][a-z]{2} [0-9]+ [0-9]{4}:\n";"") |
           gsub("(?<label>User|Tool (Call|Result) lookup)( \\([0-9]+:[0-9]{2} [AP]M\\))?: "; "\(.label): ")))
         else error("missing observer date/time") end |
         if $mode=="tools" and (length != 4 or .[1].text != "Tool Call lookup: card: \"test\"\nTool Result lookup: Ready for review.")
         then error("missing tool exchange in observer history") else . end)
    else
      ($db[if .body.messages then 0 else 1 end].observations | capture("id=\"(?<id>[0-9a-f]{16})\"").id) as $id |
      (if .body.messages then .body.system[3].text else .body.input[3].content end) |=
        if contains($id) then sub($id;"<group>") else error("missing committed group") end
    end
  ' "$file.provider.jsonl" >"$file.compared.jsonl"
  [[ $(wc -l <"$file.compared.jsonl") == 6 ]]
}
