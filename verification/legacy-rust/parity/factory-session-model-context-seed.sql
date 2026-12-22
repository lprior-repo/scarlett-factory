-- Synthetic rows captured from the pinned Factory PostgreSQL oracle. Connection-local only.
CREATE TEMP TABLE factory_project_repositories (
    id uuid NOT NULL,
    connection_id text NOT NULL,
    repository_id text NOT NULL,
    branch text,
    setup_command text,
    teardown_command text,
    "position" integer DEFAULT 0 NOT NULL,
    in_environment boolean DEFAULT true NOT NULL,
    last_build_status text DEFAULT 'unbuilt'::text NOT NULL,
    last_build_error text,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TEMP TABLE factory_project_source_control_connections (
    id uuid NOT NULL,
    factory_project_id text CONSTRAINT factory_project_source_control_conn_factory_project_id_not_null NOT NULL,
    integration_id text CONSTRAINT factory_project_source_control_connecti_integration_id_not_null NOT NULL,
    installation_id text CONSTRAINT factory_project_source_control_connect_installation_id_not_null NOT NULL,
    created_by_user_id text CONSTRAINT factory_project_source_control_conn_created_by_user_id_not_null NOT NULL,
    created_at timestamp with time zone NOT NULL
);

CREATE TEMP TABLE factory_projects (
    id uuid NOT NULL,
    org_id text NOT NULL,
    created_by text NOT NULL,
    name text NOT NULL,
    description text,
    default_model_id text,
    model_scope text DEFAULT 'hybrid'::text NOT NULL,
    default_thinking_level text DEFAULT 'medium'::text NOT NULL,
    model_packs jsonb,
    default_model_pack_id text,
    auto_run_enabled boolean DEFAULT false NOT NULL,
    sandbox_working_directory text,
    sandbox_settings jsonb,
    workspace_setup_command text,
    active_template_id text,
    active_template_heads jsonb,
    last_build_id text,
    last_build_heads jsonb,
    last_build_inputs text,
    last_build_attempted_at timestamp with time zone,
    last_push_build_at timestamp with time zone,
    build_start_uncertain boolean DEFAULT false NOT NULL,
    build_start_uncertain_since timestamp with time zone,
    build_start_claim text,
    build_start_claim_expires_at timestamp with time zone,
    build_on_push_enabled boolean DEFAULT false NOT NULL,
    build_push_debounce_minutes integer DEFAULT 30 NOT NULL,
    self_review_enabled boolean DEFAULT false NOT NULL,
    environment_backfilled_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TEMP TABLE factory_run_bindings (
    id uuid NOT NULL,
    org_id text NOT NULL,
    factory_project_id text NOT NULL,
    work_item_id text NOT NULL,
    role text NOT NULL,
    thread_id text NOT NULL,
    resource_id text NOT NULL,
    session_id text NOT NULL,
    branch text NOT NULL,
    status text NOT NULL,
    created_at timestamp with time zone NOT NULL,
    revoked_at timestamp with time zone,
    stop_requested_at timestamp with time zone
);

CREATE TEMP TABLE source_control_sessions (
    id uuid NOT NULL,
    session_id text NOT NULL,
    project_repository_id text NOT NULL,
    factory_project_id text,
    org_id text NOT NULL,
    user_id text NOT NULL,
    branch text NOT NULL,
    base_branch text NOT NULL,
    title text,
    visibility text,
    origin_session_id text,
    origin_thread_id text,
    origin_muted_at timestamp with time zone,
    sandbox_id text,
    sandbox_workdir text,
    materialized_at timestamp with time zone,
    first_message_at timestamp with time zone,
    first_meaningful_exec_at timestamp with time zone,
    resources_migrated_at timestamp with time zone,
    visibility_checked_at timestamp with time zone,
    created_at timestamp with time zone NOT NULL,
    updated_at timestamp with time zone NOT NULL
);

CREATE TEMP TABLE user_default_models (
    id uuid NOT NULL,
    org_id text NOT NULL,
    user_id text NOT NULL,
    model_id text NOT NULL,
    thinking_level text,
    model_packs jsonb,
    default_model_pack_id text,
    updated_at timestamp with time zone NOT NULL
);

INSERT INTO pg_temp.factory_project_repositories VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-000000000014', 'a0b1c2d3-e4f5-6789-abcd-000000000032', NULL, NULL, NULL, 0, true, 'unbuilt', NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_project_repositories VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000029', 'a0b1c2d3-e4f5-6789-abcd-000000000015', 'a0b1c2d3-e4f5-6789-abcd-000000000033', NULL, NULL, NULL, 0, true, 'unbuilt', NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_project_repositories VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000002a', 'malformed-unrelated-connection', 'a0b1c2d3-e4f5-6789-abcd-000000000034', NULL, NULL, NULL, 0, true, 'unbuilt', NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_project_source_control_connections VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000014', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'fixture-git', 'a0b1c2d3-e4f5-6789-abcd-00000000001e', 'user-fixture-principal', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_project_source_control_connections VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000015', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'unconfigured-fixture-git', 'a0b1c2d3-e4f5-6789-abcd-00000000001f', 'user-fixture-principal', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_projects VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'interactive', NULL, 'fixture/legacy-project-default', 'hybrid', 'medium', NULL, NULL, false, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, false, 30, false, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_projects VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000000b', 'org-fixture-local', 'user-fixture-principal', 'factory', NULL, 'fixture/legacy-project-default', 'hybrid', 'medium', '[{"id": "current", "name": "Current", "models": [{"modelId": "fixture/pack-default", "thinkingLevel": "medium"}]}]', 'current', false, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, false, 30, false, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_projects VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000000c', 'org-fixture-other', 'user-fixture-principal', 'other', NULL, 'fixture/legacy-project-default', 'factory', 'medium', NULL, NULL, false, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, false, 30, false, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_projects VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000000d', 'org-fixture-local', 'user-fixture-principal', 'fixed', NULL, 'fixture/legacy-project-default', 'factory', 'medium', NULL, NULL, false, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, false, 30, false, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_projects VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000000e', 'org-fixture-local', 'user-fixture-principal', 'personal', NULL, 'fixture/legacy-project-default', 'user', 'medium', NULL, NULL, false, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, false, NULL, NULL, NULL, false, 30, false, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000ca', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000b', 'fixture-work-item', 'fixture-role', 'thread-bound-hybrid-selects-historical-project', 'shared-fixture-resource', 'bound-hybrid-selects-historical-project', 'fixture-branch', 'revoked', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000cc', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000b', 'fixture-work-item', 'fixture-role', 'thread-wrong-address-binding-cannot-select-project', 'different-fixture-resource', 'wrong-address-binding-cannot-select-project', 'fixture-branch', 'active', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000ce', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000b', 'fixture-work-item', 'fixture-role', 'thread-same-project-historical-bindings', 'shared-fixture-resource', 'same-project-historical-bindings', 'fixture-branch', 'revoked', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000cf', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000b', 'fixture-work-item', 'fixture-role', 'thread-same-project-historical-bindings', 'shared-fixture-resource', 'same-project-historical-bindings', 'fixture-branch', 'revoked', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000d2', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000e', 'fixture-work-item', 'fixture-role', 'thread-user-scope-run-uses-owner-pack', 'shared-fixture-resource', 'user-scope-run-uses-owner-pack', 'fixture-branch', 'active', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000de', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000b', 'fixture-work-item', 'fixture-role', 'thread-binding-does-not-replace-missing-source-project', 'shared-fixture-resource', 'binding-does-not-replace-missing-source-project', 'fixture-branch', 'active', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000ec', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000b', 'fixture-work-item', 'fixture-role', 'thread-ambiguous-historical-bindings', 'shared-fixture-resource', 'ambiguous-historical-bindings', 'fixture-branch', 'active', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.factory_run_bindings VALUES ('a0b1c2d3-e4f5-6789-abcd-0000000000ed', 'org-fixture-local', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'fixture-work-item', 'fixture-role', 'thread-ambiguous-historical-bindings', 'shared-fixture-resource', 'ambiguous-historical-bindings', 'fixture-branch', 'revoked', '2026-01-02 03:04:05+00', NULL, NULL);
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000064', 'shared-owner-default', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-owner', 'fixture/shared-owner-default', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000065', 'bound-hybrid-selects-historical-project', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'fixture/bound-hybrid-selects-historical-project', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000066', 'wrong-address-binding-cannot-select-project', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'fixture/wrong-address-binding-cannot-select-project', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000067', 'same-project-historical-bindings', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'fixture/same-project-historical-bindings', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000068', 'factory-scope-session-uses-legacy-pack', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000d', 'org-fixture-local', 'user-fixture-principal', 'fixture/factory-scope-session-uses-legacy-pack', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000069', 'user-scope-run-uses-owner-pack', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-owner', 'fixture/user-scope-run-uses-owner-pack', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000006a', 'no-personal-defaults', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-missing', 'fixture/no-personal-defaults', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000006b', 'missing-repository-does-not-resolve-owner', 'a0b1c2d3-e4f5-6789-abcd-000000000031', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'fixture/missing-repository-does-not-resolve-owner', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000006c', 'private-other-user', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-owner', 'fixture/private-other-user', 'main', NULL, 'private', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000006d', 'private-owner', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'fixture/private-owner', 'main', NULL, 'private', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000006e', 'cross-org-source', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000c', 'org-fixture-other', 'user-fixture-principal', 'fixture/cross-org-source', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000006f', 'binding-does-not-replace-missing-source-project', 'a0b1c2d3-e4f5-6789-abcd-000000000028', NULL, 'org-fixture-local', 'user-fixture-principal', 'fixture/binding-does-not-replace-missing-source-project', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000075', 'source-project-cross-org', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000c', 'org-fixture-local', 'user-fixture-principal', 'fixture/source-project-cross-org', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000076', 'ambiguous-historical-bindings', 'a0b1c2d3-e4f5-6789-abcd-000000000028', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'fixture/ambiguous-historical-bindings', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.source_control_sessions VALUES ('a0b1c2d3-e4f5-6789-abcd-000000000077', 'unconfigured-source-control-partition', 'a0b1c2d3-e4f5-6789-abcd-000000000029', 'a0b1c2d3-e4f5-6789-abcd-00000000000a', 'org-fixture-local', 'user-fixture-principal', 'fixture/unconfigured-source-control-partition', 'main', NULL, 'org', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, '2026-01-02 03:04:05+00', '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.user_default_models VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000003c', 'org-fixture-local', 'user-fixture-owner', 'fixture/owner-default', 'high', NULL, NULL, '2026-01-02 03:04:05+00');
INSERT INTO pg_temp.user_default_models VALUES ('a0b1c2d3-e4f5-6789-abcd-00000000003d', 'org-fixture-local', 'user-fixture-principal', 'fixture/principal-default', 'not-a-setting', NULL, NULL, '2026-01-02 03:04:05+00');
