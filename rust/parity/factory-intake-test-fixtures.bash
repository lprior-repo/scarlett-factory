# Extends the isolated intake dry-run fixture; sourced only after the lab guard.
load_test_fixtures() {
    sql <<'SQL'
BEGIN;
UPDATE factory_intake_route_locks SET intake_order = '["work","review"]'
WHERE org_id = 'local' AND factory_project_id = 'e3100000-0000-4000-8000-000000000005';
UPDATE factory_board_items SET metadata = '{"intakeRouteId":"previous-route"}'
WHERE id = 'e3120000-0000-4000-8000-000000000003';
UPDATE factory_work_item_sources SET url = 'https://github.com/Acme/Widget/issues/82'
WHERE work_item_id = 'e3110000-0000-4000-8000-000000000003' AND role = 'attached';
UPDATE factory_work_item_sources SET url = 'https://github.com/Acme/Widget/pull/12'
WHERE work_item_id = 'e3110000-0000-4000-8000-000000000003' AND role = 'origin';
UPDATE factory_intake_decisions SET url = 'https://gitlab.example/group/nested/repo/-/merge_requests/91'
WHERE id = 'e3170001-0000-4000-8000-000000000001';
UPDATE factory_intake_decisions SET url = 'https://gitlab.example/group/nested/repo/-/issues/91', outcome = 'placed'
WHERE id = 'e3170001-0000-4000-8000-000000000009';
UPDATE factory_intake_decisions SET url = 'https://example.net/window/items/' || split_part(source_key, '-', 2)
WHERE id::text LIKE 'e3170004-%';

INSERT INTO factory_rule_ingress (id, org_id, factory_project_id, identity, result, created_at)
VALUES ('e3190002-0000-4000-8000-000000000001', 'local', 'e3100000-0000-4000-8000-000000000001', 'event-route:intake-test-103', '{}', '2026-01-03'),
       ('e3190002-0000-4000-8000-000000000003', 'other-org', 'e3100000-0000-4000-8000-000000000001', 'event-route:intake-test-104', '{}', '2026-01-03');
INSERT INTO factory_rule_evaluations (id, ingress_id, created_at)
VALUES ('e3190002-0000-4000-8000-000000000002', 'e3190002-0000-4000-8000-000000000001', '2026-01-03');
INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, work_item_id, evaluation_id, idempotency_key,
    causal_chain, decision, status, attempts, failure_occurrence, available_at, created_at, updated_at)
SELECT ('e3190001-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid,
    org, 'e3100000-0000-4000-8000-000000000001', 'e3120000-0000-4000-8000-' || lpad(card::text,12,'0'),
    'e3190002-0000-4000-8000-000000000002', 'intake-test-' || n, '[]', decision::jsonb,
    status, 0, 0, '2099-01-01', at::timestamptz, at::timestamptz
FROM (VALUES
 (101,3,'local','pending','2026-01-03 00:00:01','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":["BUG"],"removed":[]}}}'),
 (102,3,'local','retry','2026-01-03 00:00:02','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":[],"removed":["bug"]}}}'),
 (103,3,'local','pending','2026-01-03 00:00:03','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":["pre-receipt"],"removed":[]},"actorTrusted":true,"pullRequestTrusted":true}}'),
 (104,3,'local','pending','2026-01-03 00:00:04.000999','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":["kept","status: auto-triaged"],"removed":[]},"actorTrusted":true,"pullRequestTrusted":true}}'),
 (105,3,'local','pending','2026-01-03 00:00:04.000001','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":["KEPT","fresh"],"removed":[]},"actorTrusted":true,"pullRequestTrusted":false}}'),
 (106,3,'local','dismissed','2026-01-03 00:00:05','{"type":"routeEvent","event":{"type":"pull_request.updated","pullRequest":"112","labels":{"added":[],"removed":["fresh"]}}}'),
 (107,3,'local','succeeded','2026-01-03 00:00:06','{"type":"transition","stage":"done","event":{"type":"pull_request.merged","pullRequest":"112"}}'),
 (108,3,'other-org','succeeded','2026-01-03 00:00:07','{"type":"routeEvent","event":{"type":"work_item.closed"}}'),
 (201,2,'local','pending','2026-01-03 00:00:01','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":["unread"],"removed":[]}}}'),
 (202,2,'local','pending','2026-01-03 00:20:00','{"type":"routeEvent","event":{"type":"work_item.updated","labels":{"added":["still-unread"],"removed":[]}}}')
) v(n,card,org,status,at,decision);

INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, work_item_id, evaluation_id, idempotency_key,
    causal_chain, decision, status, attempts, failure_occurrence, available_at, created_at, updated_at)
SELECT ('e3190001-0000-4000-8000-' || lpad(n::text,12,'0'))::uuid,
    'local', 'e3100000-0000-4000-8000-000000000001',
    CASE WHEN n < 1000 THEN 'e3120000-0000-4000-8000-000000000002' ELSE 'e3120000-0000-4000-8000-000000000008' END,
    'e3190002-0000-4000-8000-000000000002', 'intake-test-' || n, '[]',
    CASE WHEN n < 1000 THEN '{"type":"invokeSkill","skillName":"fixture","role":"work"}'::jsonb
        ELSE '{"type":"routeEvent","event":{"type":"work_item.reopened"}}'::jsonb END,
    'succeeded', 0, 0, '2099-01-01', '2026-01-03'::timestamptz + n * interval '1 second', '2026-01-03'
FROM (SELECT generate_series(301,500) AS n UNION ALL SELECT generate_series(1001,1012)) fixture;
COMMIT;
SQL
}

run_test_cases() {
    jq -cn '
      def project($n): "e3100000-0000-4000-8000-00000000000"+($n|tostring);
      def card($n): "e3120000-0000-4000-8000-"+(("000000000000"+($n|tostring))[-12:]);
      def decision($n): "e3170001-0000-4000-8000-"+(("000000000000"+($n|tostring))[-12:]);
      def route($name;$events;$target): {name:$name,on:$events,target:$target};
      def board($key;$routes): {boardKey:$key,routes:$routes};
      def when($field;$operator;$value): {operator:"AND",conditions:[{field:$field,operator:$operator,value:$value}]};
      def raw($name;$project;$body): {name:$name,method:"POST",path:("/web/factory/projects/"+$project+"/intake/test"),body:$body};
      def call($name;$project;$body): raw($name;project($project);($body|tojson));
      def check($name;$body): call($name;1;$body);
      def bycard($name;$n): check($name;{itemId:card($n)});
      def drafts: [board("zebra";[
          route("move with new label";["work_item.updated"];{moveToBoardKey:"alpha"})+{when:when("event.labels.added";"contains";"green")},
          route("take the same event";["work_item.updated"];{}),
          route("disabled follow-up";["work_item.updated"];{})+{enabled:false},
          route("closed to Done";["work_item.closed"];{phaseKey:"done"}),
          route("trusted PR only";["pull_request.updated"];{})+{when:when("pullRequest.trusted";"equals";true)}
      ])];
      bycard("saved-card";3),
      bycard("history-over-two-hundred";2),
      bycard("newest-ten-and-multiple-stages";8),
      check("tried-event-and-history";{itemId:card(3),event:{type:"work_item.updated",labels:{added:["green"]},assignees:{}},boards:drafts}),
      check("close-to-terminal";{itemId:card(3),event:{type:"work_item.closed",reason:"completed"},boards:drafts}),
      check("pr-settles-terminal-card";{itemId:card(10),event:{type:"pull_request.merged"}}),
      check("update-ignores-terminal-card";{itemId:card(10),event:{type:"work_item.updated",labels:{removed:["bug"]}}}),
      check("event-on-missing-board";{itemId:card(9),event:{type:"work_item.closed"}}),
      check("trusted-pr-rule";{itemId:card(3),event:{type:"pull_request.updated",pullRequestTrusted:true,labels:{added:["safe"]}},boards:drafts}),
      bycard("legacy-boardless-pr";4),
      call("retained-custom-review";2;{itemId:card(204)}),
      call("retained-retired-review";5;{itemId:card(205)}),
      check("arrives-with-phase-refusal";{itemId:card(3),boards:[board("work";[route("cannot build PR";["pull_request.opened"];{phaseKey:"landing"})])]}),
      check("draft-trace-winner-and-loser";{itemId:card(1),order:["alpha","work","zebra","new"],boards:[board("alpha";[
          route("not this title";["work_item.opened"];{})+{when:when("item.title";"equals";"never")},
          route("needs author";["work_item.opened"];{})+{when:{operator:"OR",conditions:[{field:"source.repository",operator:"exists"},{field:"item.author",operator:"equals",value:"nobody"}]}},
          route("only PRs";["pull_request.opened"];{}),
          route("winner";["work_item.opened"];{}),route("loser";["work_item.opened"];{})
      ])]}),
      check("draft-no-match";{itemId:card(1),boards:[board("work";[]),board("alpha";[]),board("new";[]),board("zebra";[])]}),
      check("attached-source-url";{url:" HTTPS://WWW.GITHUB.COM/acme/widget/pulls/82?from=related#main "}),
      check("stored-gitlab-url";{url:"https://gitlab.example/GROUP/NESTED/repo/-/merge_requests/91#ref"}),
      check("different-gitlab-family";{url:"https://gitlab.example/group/nested/repo/-/issues/91"}),
      check("stored-closed-issue";{itemId:decision(1),boards:[board("zebra";[route("joins the still-active issue";["pull_request.opened"];{})+{when:when("pullRequest.closesIssue";"equals";true)}])]}),
      check("stored-resolved-by-id";{itemId:decision(9)}),
      check("stored-key-absent-by-id";{itemId:decision(11)}),
      check("foreign-decision";{itemId:decision(8)}),
      check("decision-without-arrival";{itemId:decision(10)}),
      check("foreign-card";{itemId:card(204)}),
      check("event-needs-card-id";{itemId:decision(1),event:{type:"work_item.closed"}}),
      check("event-needs-card-url";{url:"https://example.net/unknown",event:{type:"work_item.closed"}}),
      call("url-at-window-edge";7;{url:"https://example.net/window/items/2/"}),
      call("url-below-window";7;{url:"https://example.net/window/items/1"}),
      check("unsupported-url";{url:"https://example.net/unknown"}),
      check("exactly-one-source-required";{}),
      check("reject-both-sources";{itemId:card(1),url:"https://example.net/1"}),
      check("reject-uuid-and-url";{itemId:"invalid",url:"not a URL"}),
      check("reject-unknown-draft-first";{itemId:card(999),boards:[board("missing";[])]}),
      check("reject-wrong-order-before-item";{itemId:card(999),order:[]}),
      check("malformed-event-fields";{url:false,event:{type:"work_item.created",reason:"oops",labels:{added:["",7],extra:[]},assignees:null,pullRequestTrusted:1,extra:false}}),
      check("reject-too-many-labels";{itemId:card(1),event:{type:"work_item.updated",labels:{removed:[range(101)|"repeat"]}}}),
      check("reject-long-url-and-label";{url:("https://example.net/"+("x"*2000)),event:{type:"work_item.updated",labels:{added:[("y"*501)]}}}),
      check("astral-characters-count-once";{itemId:card(1),event:{type:"work_item.updated",labels:{added:[("🧪"*251)]}}}),
      raw("unknown-project-before-body";project(8);"{bad")
    ' > "$proof/inputs.jsonl"
    jq -c 'select(.name == "draft-trace-winner-and-loser")' "$proof/inputs.jsonl" > "$proof/forced.jsonl"
    jq -cn '{name:"cold-missing",method:"POST",path:"/web/factory/projects/e3100000-0000-4000-8000-000000000003/intake/test",
        body:({itemId:"e3120000-0000-4000-8000-000000000999"}|tojson)}' > "$proof/cold.jsonl"
    run_replay saved '' "$proof/inputs.jsonl"
    run_replay forced-route-list route-list "$proof/forced.jsonl"
    run_replay cold '' "$proof/cold.jsonl" true

    local cases=$proof/saved/rust/app-cases/http
    jq -e '.item.kind == "card" and .item.url == "https://github.com/Acme/Widget/pull/12"
        and .current.routeId == "previous-route"' "$cases/attached-source-url.body" >/dev/null
    jq -e '.moves[0].decisionId == null and .moves[0].to.boardKey == "alpha"
        and .moves[0].event.labels.removed == [] and .moves[0].event.assignees == {added:[],removed:[]}
        and any(.moves[]; .outcome == "ignored" and (.reason|startswith("Its labels")))
        and any(.moves[]; .event.labels.added == ["KEPT","fresh"] and .event.pullRequestTrusted == false)' "$cases/tried-event-and-history.body" >/dev/null
    jq -e '.moves[0].outcome == "unknown" and .moves[0].event.labels.added == ["still-unread"]' "$cases/history-over-two-hundred.body" >/dev/null
    jq -e '.current.phase == null and (.moves|length) == 10 and (.moves[0].decisionId|endswith("1012")) and (.moves[-1].decisionId|endswith("1003"))' "$cases/newest-ten-and-multiple-stages.body" >/dev/null
    jq -e '.placement.routeId == "draft:alpha:3" and [.boards[0].rules[].outcome] == ["no_match","no_match","no_match","took","lost"]
        and .boards[0].rules[1].failed[0].actual == null' "$cases/draft-trace-winner-and-loser.body" >/dev/null
    jq -e '.item.kind == "not_routed" and .moves == [] and .current == null' "$cases/stored-gitlab-url.body" >/dev/null
    jq -e '.error == "intake_url_unsupported"' "$cases/url-below-window.body" >/dev/null
    printf 'PASS item identity, draft traces, scoped receipts, and history limits\n'
}
