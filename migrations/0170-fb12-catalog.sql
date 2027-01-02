CREATE TABLE IF NOT EXISTS scarlett_api_mcp_servers (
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
    PRIMARY KEY (org_id, project_id, id)
);

CREATE TABLE IF NOT EXISTS scarlett_api_environments (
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
    PRIMARY KEY (org_id, project_id, id)
);

CREATE TABLE IF NOT EXISTS scarlett_api_environment_seed (
    org_id text NOT NULL,
    project_id text NOT NULL,
    PRIMARY KEY (org_id, project_id)
);
