//! Fixture statements for the workflow read tests. The SQL is embedded verbatim.
#![allow(dead_code)]

/// Seeds the `full-parent` and `full-child` runs for `workflow_full_run`.
pub const FULL_RUN: &str = r##"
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
"##;

/// Seeds the `state-*` runs for `workflow_state_reads`.
pub const STATE_JOURNAL: &str = r##"
INSERT INTO public.mastra_workflow_runs
    (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared", "stateSeq",
     "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
SELECT workflow_name, run_id, 'running', '{}'::jsonb, last_seq, 0, shared, last_seq, 0, 0,
       'state-fixture', '2026-01-01', '2026-01-01', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'
FROM (VALUES
    ('state-parent', 'shared', 6, true),
    ('state-child', 'shared', 4, false),
    ('state-orphan', 'shared', 2, false),
    ('state-empty', 'shared', 0, false),
    ('state-false', 'shared', 1, false),
    ('state-cycle', 'shared', 1, true)
) AS fixtures (workflow_name, run_id, last_seq, shared);

INSERT INTO public.mastra_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload)
SELECT workflow_name, 'shared', seq, kind, step_id, payload::jsonb
FROM (VALUES
    ('state-parent', 1, 'state', NULL, '{"old":true}'),
    ('state-parent', 2, 'state', NULL, '{"picked":{"count":1},"keep":"parent","hidden":"large"}'),
    ('state-parent', 3, 'state-patch', NULL, '[{"op":"set","path":["picked","count"],"value":2}]'),
    ('state-parent', 4, 'state-draft', NULL, '{"on":{"seq":3},"ops":[{"op":"set","path":["fromDraft"],"value":"first"}]}'),
    ('state-parent', 5, 'state-draft', NULL, '{"on":{"seq":4,"draft":true},"ops":[{"op":"set","path":["picked","draft"],"value":true}]}'),
    ('state-parent', 6, 'step', 'ignored', '{"fromStep":true}'),
    ('state-child', 1, 'state-base', NULL, '{"workflowName":"state-parent","runId":"shared","seq":5,"draft":true}'),
    ('state-child', 2, 'state-patch', NULL, '[{"op":"set","path":["picked","count"],"value":9}]'),
    ('state-child', 3, 'state-patch', NULL, '[{"op":"set","path":[],"value":{"picked":null,"hidden":true,"root":7}}]'),
    ('state-child', 4, 'state-patch', NULL, '[{"op":"delete","path":["hidden"]}]'),
    ('state-orphan', 1, 'state-base', NULL, '{"workflowName":"missing","runId":"shared","seq":3}'),
    ('state-orphan', 2, 'state-patch', NULL, '[{"op":"set","path":["survives"],"value":true}]'),
    ('state-false', 1, 'state', NULL, 'false'),
    ('state-cycle', 1, 'state-base', NULL, '{"workflowName":"state-cycle","runId":"shared","seq":1}')
) AS fixtures (workflow_name, seq, kind, step_id, payload);
"##;
