use std::collections::BTreeMap;

use sqlx::{PgConnection, PgPool, Postgres, Row};

use super::configuration_validation::{environment_revision, mcp_revision};
use super::*;

pub trait McpServerStore: Send + Sync {
    fn list(&self, scope: Scope) -> BoxFuture<Result<Vec<McpServer>, ConfigurationError>>;
    fn get(
        &self,
        scope: Scope,
        id: ConfigurationId,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>>;
    fn create(
        &self,
        scope: Scope,
        id: ConfigurationId,
        draft: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>>;
    fn replace(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
        replacement: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>>;
    fn delete(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
    ) -> BoxFuture<Result<(), ConfigurationError>>;
}

pub trait EnvironmentStore: Send + Sync {
    fn list(&self, scope: Scope) -> BoxFuture<Result<Vec<Environment>, ConfigurationError>>;
    fn get(
        &self,
        scope: Scope,
        id: ConfigurationId,
    ) -> BoxFuture<Result<Environment, ConfigurationError>>;
    fn create(
        &self,
        scope: Scope,
        id: ConfigurationId,
        settings: EnvironmentSettings,
    ) -> BoxFuture<Result<Environment, ConfigurationError>>;
    fn replace(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
        settings: EnvironmentSettings,
    ) -> BoxFuture<Result<Environment, ConfigurationError>>;
    fn delete(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
    ) -> BoxFuture<Result<(), ConfigurationError>>;
}

#[derive(Clone)]
pub struct PgConfigurationStore {
    pool: PgPool,
    local_enabled: bool,
}

impl PgConfigurationStore {
    pub fn new(pool: PgPool, local_enabled: bool) -> Self {
        Self {
            pool,
            local_enabled,
        }
    }

    pub(crate) fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub(crate) fn local_enabled(&self) -> bool {
        self.local_enabled
    }

    fn add_local_environment(
        &self,
        environments: &mut Vec<Environment>,
    ) -> Result<(), ConfigurationError> {
        environments.retain(|environment| environment.id.as_str() != "local");
        if self.local_enabled {
            environments.push(local_environment()?);
            environments.sort_by(|left, right| left.id.cmp(&right.id));
        }
        Ok(())
    }

    fn require_run_environment(
        &self,
        environments: &[Environment],
        requested_id: Option<&str>,
    ) -> Result<(), ConfigurationError> {
        let id = requested_id.unwrap_or("default");
        if environments
            .iter()
            .any(|environment| environment.id.as_str() == id)
        {
            Ok(())
        } else {
            Err(ConfigurationError::RunEnvironment(id.to_owned()))
        }
    }
}

fn environment_id(value: String) -> Result<ConfigurationId, ConfigurationError> {
    ConfigurationId::new(ConfigurationKind::Environment, value)
        .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))
}

fn mcp_id(value: String) -> Result<ConfigurationId, ConfigurationError> {
    ConfigurationId::new(ConfigurationKind::McpServer, value)
        .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))
}

fn stored_revision(
    value: String,
    kind: ConfigurationKind,
) -> Result<ConfigurationRevision, ConfigurationError> {
    value.parse().map_err(|_| ConfigurationError::store(kind))
}

fn stored_map(
    value: Option<serde_json::Value>,
    kind: ConfigurationKind,
) -> Result<HashMap<String, String>, ConfigurationError> {
    match value {
        None => Ok(HashMap::new()),
        Some(value) => serde_json::from_value(value).map_err(|_| ConfigurationError::store(kind)),
    }
}

fn stored_string_list(
    value: Option<serde_json::Value>,
    kind: ConfigurationKind,
) -> Result<Vec<String>, ConfigurationError> {
    match value {
        None => Ok(Vec::new()),
        Some(value) => serde_json::from_value(value).map_err(|_| ConfigurationError::store(kind)),
    }
}

fn environment_columns() -> &'static str {
    "id, revision, provider, cwd, image_docker, image_dockerfile_inline, resources_cpu, resources_memory, resources_disk, network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal, lifecycle_auto_stop, labels_json, env_json, allow_local"
}

fn bind_environment_write<'q>(
    mut query: sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>,
    scope: &'q Scope,
    id: &'q ConfigurationId,
    revision: &'q ConfigurationRevision,
    settings: &'q EnvironmentSettings,
) -> Result<sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>, ConfigurationError> {
    let dockerfile = settings
        .image
        .dockerfile
        .as_ref()
        .map(DockerfileSource::inline_value)
        .transpose()?;
    query = query
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id.as_str())
        .bind(revision.as_str())
        .bind(&settings.provider)
        .bind(&settings.cwd)
        .bind(&settings.image.docker)
        .bind(dockerfile)
        .bind(settings.resources.cpu)
        .bind(settings.resources.memory.map(|value| value.to_string()))
        .bind(settings.resources.disk.map(|value| value.to_string()))
        .bind(settings.network.mode.as_str())
        .bind(list_json(
            &settings.network.allow,
            ConfigurationKind::Environment,
        )?)
        .bind(settings.lifecycle.preserve)
        .bind(settings.lifecycle.stop_on_terminal)
        .bind(settings.lifecycle.auto_stop.map(|value| value.to_string()))
        .bind(map_json(&settings.labels, ConfigurationKind::Environment)?)
        .bind(map_json(&settings.env, ConfigurationKind::Environment)?)
        .bind(settings.allow_local);
    Ok(query)
}

fn map_json(
    map: &HashMap<String, String>,
    kind: ConfigurationKind,
) -> Result<serde_json::Value, ConfigurationError> {
    let sorted = map.iter().collect::<BTreeMap<_, _>>();
    serde_json::to_value(sorted).map_err(|_| ConfigurationError::store(kind))
}

fn list_json(
    values: &[String],
    kind: ConfigurationKind,
) -> Result<serde_json::Value, ConfigurationError> {
    serde_json::to_value(values).map_err(|_| ConfigurationError::store(kind))
}

struct CasOutcome {
    changed: bool,
    actual_revision: Option<String>,
}

fn cas_error(
    kind: ConfigurationKind,
    id: &ConfigurationId,
    outcome: CasOutcome,
) -> ConfigurationError {
    match outcome.actual_revision.as_deref() {
        Some(_) => ConfigurationError::StaleRevision {
            kind,
            id: id.clone(),
        },
        None => ConfigurationError::NotFound {
            kind,
            id: id.clone(),
        },
    }
}

pub(crate) async fn seed_default_environment(
    connection: &mut PgConnection,
    scope: &Scope,
    provider: &str,
) -> Result<(), ConfigurationError> {
    let kind = ConfigurationKind::Environment;
    let image = match provider {
        "docker" => ImageSettings {
            docker: Some("buildpack-deps:noble".to_owned()),
            dockerfile: None,
        },
        "daytona" => ImageSettings {
            docker: None,
            dockerfile: Some(DockerfileSource::Inline {
                value: "FROM buildpack-deps:noble\n".to_owned(),
            }),
        },
        _ => {
            return Err(ConfigurationError::Validation(format!(
                "no built-in default environment exists for sandbox provider `{provider}`"
            )));
        }
    };
    let settings = EnvironmentSettings {
        provider: provider.to_owned(),
        allow_local: false,
        cwd: None,
        image,
        resources: ResourceSettings {
            cpu: Some(2),
            memory: Some(Size::from_str("4GB").map_err(|_| ConfigurationError::store(kind))?),
            disk: None,
        },
        network: NetworkSettings::default(),
        lifecycle: LifecycleSettings::default(),
        labels: HashMap::new(),
        env: HashMap::new(),
    };
    let id = ConfigurationId::new(kind, "default")?;
    let revision = environment_revision(&settings)?;
    bind_environment_write(
        sqlx::query(
            "INSERT INTO scarlett_api_environments (org_id, project_id, id, revision, provider, cwd, image_docker, image_dockerfile_inline, resources_cpu, resources_memory, resources_disk, network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal, lifecycle_auto_stop, labels_json, env_json, allow_local) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19) ON CONFLICT (org_id, project_id, id) DO NOTHING",
        ),
        scope,
        &id,
        &revision,
        &settings,
    )?
    .execute(connection)
    .await
    .map_err(|cause| {
        tracing::error!(error = %cause, "default environment could not be saved");
        ConfigurationError::store(kind)
    })?;
    Ok(())
}

fn local_environment() -> Result<Environment, ConfigurationError> {
    let settings = EnvironmentSettings {
        provider: "local".to_owned(),
        allow_local: true,
        cwd: None,
        image: ImageSettings::default(),
        resources: ResourceSettings::default(),
        network: NetworkSettings::default(),
        lifecycle: LifecycleSettings::default(),
        labels: HashMap::new(),
        env: HashMap::new(),
    };
    let revision = environment_revision(&settings)?;
    Ok(Environment {
        id: ConfigurationId::new(ConfigurationKind::Environment, "local")?,
        revision,
        settings,
    })
}

fn mcp_from_row(row: &sqlx::postgres::PgRow) -> Result<McpServer, ConfigurationError> {
    let kind = ConfigurationKind::McpServer;
    let id = mcp_id(
        row.try_get("id")
            .map_err(|_| ConfigurationError::store(kind))?,
    )?;
    let revision = stored_revision(
        row.try_get("revision")
            .map_err(|_| ConfigurationError::store(kind))?,
        kind,
    )?;
    let transport_type: String = row
        .try_get("transport_type")
        .map_err(|_| ConfigurationError::store(kind))?;
    let protocol: Option<String> = row
        .try_get("protocol")
        .map_err(|_| ConfigurationError::store(kind))?;
    let command_json: Option<serde_json::Value> = row
        .try_get("command_json")
        .map_err(|_| ConfigurationError::store(kind))?;
    let url: Option<String> = row
        .try_get("url")
        .map_err(|_| ConfigurationError::store(kind))?;
    let port: Option<i32> = row
        .try_get("port")
        .map_err(|_| ConfigurationError::store(kind))?;
    let env_json: Option<serde_json::Value> = row
        .try_get("env_json")
        .map_err(|_| ConfigurationError::store(kind))?;
    let headers_json: Option<serde_json::Value> = row
        .try_get("headers_json")
        .map_err(|_| ConfigurationError::store(kind))?;
    let transport = match transport_type.as_str() {
        "stdio" => McpTransport::Stdio {
            command: stored_string_list(command_json, kind)?,
            env: stored_map(env_json, kind)?,
        },
        "http" => McpTransport::Http {
            protocol: match protocol.as_deref() {
                Some(value) => McpHttpProtocol::parse(value)?,
                None => McpHttpProtocol::default(),
            },
            url: url.ok_or_else(|| ConfigurationError::store(kind))?,
            headers: stored_map(headers_json, kind)?,
        },
        "sandbox" => McpTransport::Sandbox {
            protocol: match protocol.as_deref() {
                Some(value) => McpHttpProtocol::parse(value)?,
                None => McpHttpProtocol::default(),
            },
            command: stored_string_list(command_json, kind)?,
            port: u16::try_from(port.ok_or_else(|| ConfigurationError::store(kind))?)
                .map_err(|_| ConfigurationError::store(kind))?,
            env: stored_map(env_json, kind)?,
        },
        _ => return Err(ConfigurationError::store(kind)),
    };
    let startup_timeout_secs: i64 = row
        .try_get("startup_timeout_secs")
        .map_err(|_| ConfigurationError::store(kind))?;
    let tool_timeout_secs: i64 = row
        .try_get("tool_timeout_secs")
        .map_err(|_| ConfigurationError::store(kind))?;
    Ok(McpServer {
        id,
        revision,
        replacement: McpServerReplace {
            display_name: row
                .try_get("display_name")
                .map_err(|_| ConfigurationError::store(kind))?,
            description: row
                .try_get("description")
                .map_err(|_| ConfigurationError::store(kind))?,
            transport,
            startup_timeout_secs: u64::try_from(startup_timeout_secs)
                .map_err(|_| ConfigurationError::store(kind))?,
            tool_timeout_secs: u64::try_from(tool_timeout_secs)
                .map_err(|_| ConfigurationError::store(kind))?,
        },
    })
}

fn environment_from_row(row: &sqlx::postgres::PgRow) -> Result<Environment, ConfigurationError> {
    let kind = ConfigurationKind::Environment;
    let id = environment_id(
        row.try_get("id")
            .map_err(|_| ConfigurationError::store(kind))?,
    )?;
    let revision = stored_revision(
        row.try_get("revision")
            .map_err(|_| ConfigurationError::store(kind))?,
        kind,
    )?;
    let memory: Option<String> = row
        .try_get("resources_memory")
        .map_err(|_| ConfigurationError::store(kind))?;
    let disk: Option<String> = row
        .try_get("resources_disk")
        .map_err(|_| ConfigurationError::store(kind))?;
    let auto_stop: Option<String> = row
        .try_get("lifecycle_auto_stop")
        .map_err(|_| ConfigurationError::store(kind))?;
    let network_mode: String = row
        .try_get("network_mode")
        .map_err(|_| ConfigurationError::store(kind))?;
    let dockerfile: Option<String> = row
        .try_get("image_dockerfile_inline")
        .map_err(|_| ConfigurationError::store(kind))?;
    let settings = EnvironmentSettings {
        provider: row
            .try_get("provider")
            .map_err(|_| ConfigurationError::store(kind))?,
        allow_local: row
            .try_get("allow_local")
            .map_err(|_| ConfigurationError::store(kind))?,
        cwd: row
            .try_get("cwd")
            .map_err(|_| ConfigurationError::store(kind))?,
        image: ImageSettings {
            docker: row
                .try_get("image_docker")
                .map_err(|_| ConfigurationError::store(kind))?,
            dockerfile: dockerfile.map(|value| DockerfileSource::Inline { value }),
        },
        resources: ResourceSettings {
            cpu: row
                .try_get("resources_cpu")
                .map_err(|_| ConfigurationError::store(kind))?,
            memory: memory
                .as_deref()
                .map(Size::from_str)
                .transpose()
                .map_err(|_| ConfigurationError::store(kind))?,
            disk: disk
                .as_deref()
                .map(Size::from_str)
                .transpose()
                .map_err(|_| ConfigurationError::store(kind))?,
        },
        network: NetworkSettings {
            mode: NetworkMode::parse_stored(&network_mode)?,
            allow: stored_string_list(
                row.try_get("network_allow_json")
                    .map_err(|_| ConfigurationError::store(kind))?,
                kind,
            )?,
        },
        lifecycle: LifecycleSettings {
            preserve: row
                .try_get("lifecycle_preserve")
                .map_err(|_| ConfigurationError::store(kind))?,
            stop_on_terminal: row
                .try_get("lifecycle_stop_on_terminal")
                .map_err(|_| ConfigurationError::store(kind))?,
            auto_stop: auto_stop
                .as_deref()
                .map(Duration::parse_stored)
                .transpose()?,
        },
        labels: stored_map(
            row.try_get("labels_json")
                .map_err(|_| ConfigurationError::store(kind))?,
            kind,
        )?,
        env: stored_map(
            row.try_get("env_json")
                .map_err(|_| ConfigurationError::store(kind))?,
            kind,
        )?,
    };
    Ok(Environment {
        id,
        revision,
        settings,
    })
}

const MCP_COLUMNS: &str = "id, revision, display_name, description, transport_type, protocol, command_json, url, port, env_json, headers_json, startup_timeout_secs, tool_timeout_secs";

fn bind_mcp_write<'q>(
    mut query: sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>,
    scope: &'q Scope,
    id: &'q ConfigurationId,
    revision: &'q ConfigurationRevision,
    replacement: &'q McpServerReplace,
) -> Result<sqlx::query::Query<'q, Postgres, sqlx::postgres::PgArguments>, ConfigurationError> {
    let (transport_type, protocol, command_json, url, port, env_json, headers_json) =
        match &replacement.transport {
            McpTransport::Stdio { command, env } => (
                "stdio",
                None,
                Some(list_json(command, ConfigurationKind::McpServer)?),
                None,
                None,
                Some(map_json(env, ConfigurationKind::McpServer)?),
                None,
            ),
            McpTransport::Http {
                protocol,
                url,
                headers,
            } => (
                "http",
                Some(protocol.as_str()),
                None,
                Some(url.as_str()),
                None,
                None,
                Some(map_json(headers, ConfigurationKind::McpServer)?),
            ),
            McpTransport::Sandbox {
                protocol,
                command,
                port,
                env,
            } => (
                "sandbox",
                Some(protocol.as_str()),
                Some(list_json(command, ConfigurationKind::McpServer)?),
                None,
                Some(i32::from(*port)),
                Some(map_json(env, ConfigurationKind::McpServer)?),
                None,
            ),
        };
    query = query
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .bind(id.as_str())
        .bind(revision.as_str())
        .bind(&replacement.display_name)
        .bind(&replacement.description)
        .bind(transport_type)
        .bind(protocol)
        .bind(command_json)
        .bind(url)
        .bind(port)
        .bind(env_json)
        .bind(headers_json)
        .bind(
            i64::try_from(replacement.startup_timeout_secs).map_err(|_| {
                ConfigurationError::Validation(format!(
                    "mcp server startup_timeout_secs value {} exceeds the signed 64-bit range",
                    replacement.startup_timeout_secs
                ))
            })?,
        )
        .bind(i64::try_from(replacement.tool_timeout_secs).map_err(|_| {
            ConfigurationError::Validation(format!(
                "mcp server tool_timeout_secs value {} exceeds the signed 64-bit range",
                replacement.tool_timeout_secs
            ))
        })?);
    Ok(query)
}

impl McpServerStore for PgConfigurationStore {
    fn list(&self, scope: Scope) -> BoxFuture<Result<Vec<McpServer>, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let rows = sqlx::query(&format!(
                "SELECT {MCP_COLUMNS} FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 ORDER BY id"
            ))
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .fetch_all(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            rows.iter().map(mcp_from_row).collect()
        })
    }

    fn get(
        &self,
        scope: Scope,
        id: ConfigurationId,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let row = sqlx::query(&format!(
                "SELECT {MCP_COLUMNS} FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3"
            ))
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(id.as_str())
            .fetch_optional(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?
            .ok_or_else(|| ConfigurationError::NotFound {
                kind: ConfigurationKind::McpServer,
                id: id.clone(),
            })?;
            mcp_from_row(&row)
        })
    }

    fn create(
        &self,
        scope: Scope,
        id: ConfigurationId,
        draft: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let revision = mcp_revision(&draft)?;
            let query = bind_mcp_write(
                sqlx::query(
                    "INSERT INTO scarlett_api_mcp_servers (org_id, project_id, id, revision, display_name, description, transport_type, protocol, command_json, url, port, env_json, headers_json, startup_timeout_secs, tool_timeout_secs) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) ON CONFLICT (org_id, project_id, id) DO NOTHING",
                ),
                &scope,
                &id,
                &revision,
                &draft,
            )?;
            let result = query
                .execute(&store.pool)
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            if result.rows_affected() == 0 {
                return Err(ConfigurationError::AlreadyExists {
                    kind: ConfigurationKind::McpServer,
                    id,
                });
            }
            Ok(McpServer {
                id,
                revision,
                replacement: draft,
            })
        })
    }

    fn replace(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
        replacement: McpServerReplace,
    ) -> BoxFuture<Result<McpServer, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let revision = mcp_revision(&replacement)?;
            let mut transaction = store
                .pool
                .begin()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            let query = bind_mcp_write(
                sqlx::query(
                    "WITH locked AS (SELECT revision FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE), mutated AS (UPDATE scarlett_api_mcp_servers SET revision = $4, display_name = $5, description = $6, transport_type = $7, protocol = $8, command_json = $9, url = $10, port = $11, env_json = $12, headers_json = $13, startup_timeout_secs = $14, tool_timeout_secs = $15, updated_at = now() WHERE org_id = $1 AND project_id = $2 AND id = $3 AND revision = $16 AND EXISTS (SELECT 1 FROM locked WHERE locked.revision = $16) RETURNING id) SELECT EXISTS (SELECT 1 FROM mutated) AS changed, (SELECT revision FROM locked) AS actual_revision",
                ),
                &scope,
                &id,
                &revision,
                &replacement,
            )?
            .bind(expected.as_str());
            let row = query
                .fetch_one(&mut *transaction)
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            let outcome = CasOutcome {
                changed: row
                    .try_get("changed")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
                actual_revision: row
                    .try_get("actual_revision")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
            };
            if !outcome.changed {
                transaction
                    .rollback()
                    .await
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
                return Err(cas_error(ConfigurationKind::McpServer, &id, outcome));
            }
            transaction
                .commit()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            Ok(McpServer {
                id,
                revision,
                replacement,
            })
        })
    }

    fn delete(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
    ) -> BoxFuture<Result<(), ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let row = sqlx::query(
                "WITH locked AS (SELECT revision FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE), mutated AS (DELETE FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 AND id = $3 AND revision = $4 AND EXISTS (SELECT 1 FROM locked WHERE locked.revision = $4) RETURNING id) SELECT EXISTS (SELECT 1 FROM mutated) AS changed, (SELECT revision FROM locked) AS actual_revision",
            )
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(id.as_str())
            .bind(expected.as_str())
            .fetch_one(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
            let outcome = CasOutcome {
                changed: row
                    .try_get("changed")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
                actual_revision: row
                    .try_get("actual_revision")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?,
            };
            if outcome.changed {
                Ok(())
            } else {
                Err(cas_error(ConfigurationKind::McpServer, &id, outcome))
            }
        })
    }
}

impl PgConfigurationStore {
    pub async fn resolve_run_defaults(
        &self,
        scope: Scope,
        connection: &mut PgConnection,
    ) -> Result<RunDefaults, ConfigurationError> {
        self.resolve_run_defaults_for(scope, connection, None).await
    }

    pub async fn resolve_run_defaults_for(
        &self,
        scope: Scope,
        connection: &mut PgConnection,
        requested_id: Option<&str>,
    ) -> Result<RunDefaults, ConfigurationError> {
        let environment_rows = sqlx::query(&format!(
            "SELECT {} FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 ORDER BY id",
            environment_columns()
        ))
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .fetch_all(&mut *connection)
        .await
        .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
        let mut environments = environment_rows
            .iter()
            .map(environment_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        self.add_local_environment(&mut environments)?;
        self.require_run_environment(&environments, requested_id)?;
        let mcp_rows = sqlx::query(&format!(
            "SELECT {MCP_COLUMNS} FROM scarlett_api_mcp_servers WHERE org_id = $1 AND project_id = $2 ORDER BY id"
        ))
        .bind(scope.org_id())
        .bind(scope.project_id().to_string())
        .fetch_all(&mut *connection)
        .await
        .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
        let mcp_servers = mcp_rows
            .iter()
            .map(mcp_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(RunDefaults {
            environments,
            mcp_servers,
        })
    }
}

impl PgConfigurationStore {
    pub async fn record_run_revisions(
        &self,
        scope: Scope,
        connection: &mut PgConnection,
        environment: &Environment,
        mcp_servers: &[McpServer],
    ) -> Result<(), ConfigurationError> {
        let insert = sqlx::query(
            "INSERT INTO scarlett_environment_revisions (org_id, project_id, id, revision, provider, cwd, image_docker, image_dockerfile_inline, resources_cpu, resources_memory, resources_disk, network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal, lifecycle_auto_stop, labels_json, env_json, allow_local) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19) ON CONFLICT (org_id, project_id, id, revision) DO NOTHING",
        );
        bind_environment_write(
            insert,
            &scope,
            &environment.id,
            &environment.revision,
            &environment.settings,
        )?
        .execute(&mut *connection)
        .await
        .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
        for server in mcp_servers {
            let insert = sqlx::query(
                "INSERT INTO scarlett_mcp_server_revisions (org_id, project_id, id, revision, display_name, description, transport_type, protocol, command_json, url, port, env_json, headers_json, startup_timeout_secs, tool_timeout_secs) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15) ON CONFLICT (org_id, project_id, id, revision) DO NOTHING",
            );
            bind_mcp_write(
                insert,
                &scope,
                &server.id,
                &server.revision,
                &server.replacement,
            )?
            .execute(&mut *connection)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::McpServer))?;
        }
        Ok(())
    }
}

pub(crate) async fn lock_environment_for_automation_reference_check(
    connection: &mut PgConnection,
    scope: &Scope,
    id: &ConfigurationId,
) -> Result<Option<String>, ConfigurationError> {
    sqlx::query_scalar(
        "SELECT revision FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE",
    )
    .bind(scope.org_id())
    .bind(scope.project_id().to_string())
    .bind(id.as_str())
    .fetch_optional(connection)
    .await
    .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))
}

impl EnvironmentStore for PgConfigurationStore {
    fn list(&self, scope: Scope) -> BoxFuture<Result<Vec<Environment>, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            let rows = sqlx::query(&format!(
                "SELECT {} FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 ORDER BY id",
                environment_columns()
            ))
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .fetch_all(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            let mut environments = rows
                .iter()
                .map(environment_from_row)
                .collect::<Result<Vec<_>, _>>()?;
            store.add_local_environment(&mut environments)?;
            Ok(environments)
        })
    }

    fn get(
        &self,
        scope: Scope,
        id: ConfigurationId,
    ) -> BoxFuture<Result<Environment, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            if id.as_str() == "local" {
                if store.local_enabled {
                    return local_environment();
                }
                return Err(ConfigurationError::NotFound {
                    kind: ConfigurationKind::Environment,
                    id,
                });
            }
            let row = sqlx::query(&format!(
                "SELECT {} FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 AND id = $3",
                environment_columns()
            ))
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(id.as_str())
            .fetch_optional(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?
            .ok_or_else(|| ConfigurationError::NotFound {
                kind: ConfigurationKind::Environment,
                id: id.clone(),
            })?;
            environment_from_row(&row)
        })
    }

    fn create(
        &self,
        scope: Scope,
        id: ConfigurationId,
        settings: EnvironmentSettings,
    ) -> BoxFuture<Result<Environment, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            if id.as_str() == "local" {
                return Err(ConfigurationError::Reserved(id));
            }
            let revision = environment_revision(&settings)?;
            let result = bind_environment_write(
                sqlx::query(
                    "INSERT INTO scarlett_api_environments (org_id, project_id, id, revision, provider, cwd, image_docker, image_dockerfile_inline, resources_cpu, resources_memory, resources_disk, network_mode, network_allow_json, lifecycle_preserve, lifecycle_stop_on_terminal, lifecycle_auto_stop, labels_json, env_json, allow_local) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19) ON CONFLICT (org_id, project_id, id) DO NOTHING",
                ),
                &scope,
                &id,
                &revision,
                &settings,
            )?
            .execute(&store.pool)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            if result.rows_affected() == 0 {
                return Err(ConfigurationError::AlreadyExists {
                    kind: ConfigurationKind::Environment,
                    id,
                });
            }
            Ok(Environment {
                id,
                revision,
                settings,
            })
        })
    }

    fn replace(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
        settings: EnvironmentSettings,
    ) -> BoxFuture<Result<Environment, ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            if id.as_str() == "local" {
                return Err(ConfigurationError::Reserved(id));
            }
            let revision = environment_revision(&settings)?;
            let mut transaction = store
                .pool
                .begin()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            let row = bind_environment_write(
                sqlx::query(
                    "WITH locked AS (SELECT revision FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 AND id = $3 FOR UPDATE), mutated AS (UPDATE scarlett_api_environments SET revision = $4, provider = $5, cwd = $6, image_docker = $7, image_dockerfile_inline = $8, resources_cpu = $9, resources_memory = $10, resources_disk = $11, network_mode = $12, network_allow_json = $13, lifecycle_preserve = $14, lifecycle_stop_on_terminal = $15, lifecycle_auto_stop = $16, labels_json = $17, env_json = $18, allow_local = $19, updated_at = now() WHERE org_id = $1 AND project_id = $2 AND id = $3 AND revision = $20 AND EXISTS (SELECT 1 FROM locked WHERE locked.revision = $20) RETURNING id) SELECT EXISTS (SELECT 1 FROM mutated) AS changed, (SELECT revision FROM locked) AS actual_revision"
                ),
                &scope,
                &id,
                &revision,
                &settings,
            )?
            .bind(expected.as_str())
            .fetch_one(&mut *transaction)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            let outcome = CasOutcome {
                changed: row
                    .try_get("changed")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?,
                actual_revision: row
                    .try_get("actual_revision")
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?,
            };
            if !outcome.changed {
                transaction
                    .rollback()
                    .await
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
                return Err(cas_error(ConfigurationKind::Environment, &id, outcome));
            }
            transaction
                .commit()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            Ok(Environment {
                id,
                revision,
                settings,
            })
        })
    }

    fn delete(
        &self,
        scope: Scope,
        id: ConfigurationId,
        expected: ConfigurationRevision,
    ) -> BoxFuture<Result<(), ConfigurationError>> {
        let store = self.clone();
        Box::pin(async move {
            if id.as_str() == "local" {
                return Err(ConfigurationError::Reserved(id));
            }
            let mut transaction = store
                .pool
                .begin()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            let actual_revision =
                lock_environment_for_automation_reference_check(&mut transaction, &scope, &id)
                    .await?;
            if actual_revision.is_some() {
                let in_use: bool = sqlx::query_scalar(
                    "SELECT EXISTS (SELECT 1 FROM scarlett_api_automations WHERE org = $1 AND project = $2 AND environment_id = $3)",
                )
                .bind(scope.org_id())
                .bind(scope.project_id().to_string())
                .bind(id.as_str())
                .fetch_one(&mut *transaction)
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
                if in_use {
                    transaction
                        .rollback()
                        .await
                        .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
                    return Err(ConfigurationError::EnvironmentInUse(id));
                }
            }
            let row = sqlx::query(
                "DELETE FROM scarlett_api_environments WHERE org_id = $1 AND project_id = $2 AND id = $3 AND revision = $4 RETURNING revision",
            )
            .bind(scope.org_id())
            .bind(scope.project_id().to_string())
            .bind(id.as_str())
            .bind(expected.as_str())
            .fetch_optional(&mut *transaction)
            .await
            .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            let outcome = CasOutcome {
                changed: row.is_some(),
                actual_revision,
            };
            if !outcome.changed {
                transaction
                    .rollback()
                    .await
                    .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
                return Err(cas_error(ConfigurationKind::Environment, &id, outcome));
            }
            transaction
                .commit()
                .await
                .map_err(|_| ConfigurationError::store(ConfigurationKind::Environment))?;
            Ok(())
        })
    }
}
