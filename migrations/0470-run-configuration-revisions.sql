CREATE TABLE IF NOT EXISTS public.scarlett_environment_revisions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    id text NOT NULL,
    revision text NOT NULL,
    provider text NOT NULL,
    cwd text,
    image_docker text,
    image_dockerfile_inline text,
    resources_cpu integer,
    resources_memory text,
    resources_disk text,
    network_mode text NOT NULL,
    network_allow_json jsonb NOT NULL,
    lifecycle_preserve boolean NOT NULL,
    lifecycle_stop_on_terminal boolean NOT NULL,
    lifecycle_auto_stop text,
    labels_json jsonb NOT NULL,
    env_json jsonb NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, id, revision),
    CHECK (octet_length(org_id) > 0 AND octet_length(org_id) <= 256),
    CHECK (octet_length(project_id) > 0 AND octet_length(project_id) <= 256)
);

CREATE TABLE IF NOT EXISTS public.scarlett_mcp_server_revisions (
    org_id text NOT NULL,
    project_id text NOT NULL,
    id text NOT NULL,
    revision text NOT NULL,
    display_name text NOT NULL,
    description text,
    transport_type text NOT NULL,
    protocol text,
    command_json jsonb,
    url text,
    port integer,
    env_json jsonb,
    headers_json jsonb,
    startup_timeout_secs bigint NOT NULL,
    tool_timeout_secs bigint NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, id, revision),
    CHECK (octet_length(org_id) > 0 AND octet_length(org_id) <= 256),
    CHECK (octet_length(project_id) > 0 AND octet_length(project_id) <= 256)
);

DO $$
BEGIN
    IF to_regclass('public.scarlett_api_environments') IS NOT NULL THEN
        INSERT INTO public.scarlett_environment_revisions (
            org_id, project_id, id, revision, provider, cwd, image_docker,
            image_dockerfile_inline, resources_cpu, resources_memory, resources_disk,
            network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal,
            lifecycle_auto_stop, labels_json, env_json, updated_at
        )
        SELECT
            org_id, project_id, id, revision, provider, cwd, image_docker,
            image_dockerfile_inline, resources_cpu, resources_memory, resources_disk,
            network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal,
            lifecycle_auto_stop, labels_json, env_json, updated_at
        FROM public.scarlett_api_environments
        ON CONFLICT (org_id, project_id, id, revision) DO NOTHING;
    END IF;
    IF to_regclass('public.scarlett_api_mcp_servers') IS NOT NULL THEN
        INSERT INTO public.scarlett_mcp_server_revisions (
            org_id, project_id, id, revision, display_name, description, transport_type,
            protocol, command_json, url, port, env_json, headers_json,
            startup_timeout_secs, tool_timeout_secs, updated_at
        )
        SELECT
            org_id, project_id, id, revision, display_name, description, transport_type,
            protocol, command_json, url, port, env_json, headers_json,
            startup_timeout_secs, tool_timeout_secs, updated_at
        FROM public.scarlett_api_mcp_servers
        ON CONFLICT (org_id, project_id, id, revision) DO NOTHING;
    END IF;
END
$$;
