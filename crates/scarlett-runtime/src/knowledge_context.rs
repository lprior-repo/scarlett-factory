use uuid::Uuid;

#[derive(Clone, Debug, PartialEq)]
pub struct KnowledgeExecutionContext {
    pub org_id: String,
    pub project_id: Uuid,
    pub instance_key: String,
    pub agent_id: Option<String>,
    pub run_id: Option<String>,
    pub resource_id: Option<String>,
    pub thread_id: Option<String>,
    pub run_scopes: Vec<String>,
    pub scopes: serde_json::Value,
}

impl KnowledgeExecutionContext {
    pub fn new(org_id: impl Into<String>, project_id: Uuid) -> Self {
        Self {
            org_id: org_id.into(),
            project_id,
            instance_key: String::new(),
            agent_id: None,
            run_id: None,
            resource_id: None,
            thread_id: None,
            run_scopes: Vec::new(),
            scopes: serde_json::Value::Object(serde_json::Map::new()),
        }
    }
}
