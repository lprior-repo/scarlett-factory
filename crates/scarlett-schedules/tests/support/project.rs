use scarlett_schedules::{Principal, ProjectScope, Projects};

#[allow(dead_code)]
pub fn principal() -> Principal {
    Principal {
        org: "org".to_owned(),
        user: "user".to_owned(),
        projects: Projects::Any,
        scopes: vec!["*:*".to_owned()],
        admin: false,
        resource_id: None,
    }
}

pub fn scope(project: u128) -> ProjectScope {
    ProjectScope {
        org: "org".to_owned(),
        project: uuid::Uuid::from_u128(project),
    }
}
