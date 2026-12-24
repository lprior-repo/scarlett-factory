SELECT 'project', to_jsonb(t) FROM factory_projects t WHERE id::text IN ($ids) ORDER BY id;
SELECT 'connection', to_jsonb(t) FROM factory_project_source_control_connections t
  WHERE factory_project_id::text IN ($ids) ORDER BY id;
SELECT 'repository_link', to_jsonb(t) FROM factory_project_repositories t
  WHERE connection_id = '$connection' ORDER BY id;
SELECT 'repository', to_jsonb(t) FROM source_control_repositories t WHERE external_id = '5902';
SELECT 'subscription', to_jsonb(t) FROM intake_source_subscriptions t
  WHERE factory_project_id::text IN ($ids) ORDER BY id;
SELECT 'session', to_jsonb(t) FROM source_control_sessions t WHERE project_repository_id = '$repository_link' ORDER BY id;
SELECT 'session_repository', to_jsonb(t) FROM source_control_session_repositories t
  WHERE project_repository_id = '$repository_link' ORDER BY id;
SELECT 'board', jsonb_build_object('id', t.id, 'org_id', t.org_id, 'revision', t.revision, 'sessions', t.sessions)
  FROM factory_board_items t WHERE t.id::text IN ('f6000000-0000-4000-8000-0000000000d2', 'f6000000-0000-4000-8000-0000000000d3')
  ORDER BY t.id;
