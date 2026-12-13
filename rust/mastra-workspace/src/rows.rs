#[derive(Clone, Debug, PartialEq)]
pub struct ProjectRow {
    pub id: String,
    pub org_id: String,
    pub name: String,
    pub sandbox_working_directory: Option<String>,
    pub workspace_setup_command: Option<String>,
    pub sandbox_settings: Option<serde_json::Value>,
}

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

#[derive(Clone, Debug, PartialEq)]
pub struct Repository {
    pub id: String,
    pub slug: String,
    pub default_branch: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Connection {
    pub id: String,
    pub integration_id: String,
}
