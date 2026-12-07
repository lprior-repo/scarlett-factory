//! Storage rows the environment resolvers read. The caller loads them (the
//! Postgres loader is not ported yet); these types carry only the fields the
//! resolution rules use.

/// A factory project: the environment's name, workdir, setup, and settings.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRow {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub sandbox_working_directory: Option<String>,
    pub workspace_setup_command: Option<String>,
    pub sandbox_settings: Option<serde_json::Value>,
}

/// A project-repository link: one repository's membership in a project's environment.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub id: String,
    pub repository_id: String,
    pub connection_id: String,
    pub in_environment: bool,
    pub position: i64,
    pub created_at_ms: i64,
    pub branch: Option<String>,
    pub setup_command: Option<String>,
    pub teardown_command: Option<String>,
}

/// A source-control repository.
#[derive(Clone, Debug, PartialEq)]
pub struct Repository {
    pub id: String,
    pub slug: String,
    pub default_branch: String,
}

/// A source-control connection (one installation of an integration).
#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub id: String,
    pub integration_id: String,
}
