INSERT INTO public.mastra_workflow_runs
    (workflow_name, run_id, "resourceId", status, header, "lastSeq", "startStateSeq", "stateShared",
     "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt")
SELECT workflow_name, 'full-run', 'not-in-full-projection', 'running', '{"status":"running"}',
       seq, 0, shared, seq, 0, 0, 'full-run-fixture', '2026-01-01', '2026-01-01'
FROM (VALUES ('full-parent', 2, true), ('full-child', 11, false)) AS r(workflow_name, seq, shared);

INSERT INTO public.mastra_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload, first_seq)
SELECT workflow_name, 'full-run', seq, kind, step_id, payload::jsonb, first_seq
FROM (VALUES
    ('full-parent', 1, 'state', NULL, '{"keep":"parent","hidden":true}', NULL),
    ('full-parent', 2, 'state-draft', NULL, '{"on":{"seq":1},"ops":[{"op":"set","path":["draft"],"value":"included"}]}', NULL),
    ('full-child', 1, 'state-base', NULL, '{"workflowName":"full-parent","runId":"full-run","seq":2,"draft":true}', NULL),
    ('full-child', 2, 'step', 'input', '{"status":"success","output":"input stays full"}', NULL),
    ('full-child', 3, 'step', 'replaced', '{"status":"failed","output":"superseded"}', NULL),
    ('full-child', 4, 'step', 'failure', '{"status":"failed","output":"failure stays full"}', NULL),
    ('full-child', 5, 'step', 'patched', '{"status":"pending","startedAt":3}', NULL),
    ('full-child', 6, 'step-patch', 'patched', '[{"op":"set","path":["status"],"value":"success"},{"op":"set","path":["output"],"value":"patch output"}]', NULL),
    ('full-child', 7, 'step', 'absent', NULL, NULL),
    ('full-child', 8, 'step', 'replaced', '{"status":"success","metadata":null,"output":"replacement output"}', 3),
    ('full-child', 9, 'state-patch', NULL, '[{"op":"delete","path":["hidden"]}]', NULL),
    ('full-child', 10, 'step', 'plain', 'null', NULL),
    ('full-child', 11, 'state-draft', NULL, '{"state":{"uncommitted":true}}', NULL)
) AS e(workflow_name, seq, kind, step_id, payload, first_seq);
