pub mod memory_resource;
pub mod session_title;
pub mod suspended_runs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionIdentity {
    pub session_id: String,
    pub user_id: String,
    pub factory_project_id: Option<String>,
    pub branch: Option<String>,
    pub origin_session_id: Option<String>,
    pub visibility: Visibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Org,
    Private,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub resource_id: Option<String>,
    pub updated_at_ms: i64,
}

pub(crate) fn truthy(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}
