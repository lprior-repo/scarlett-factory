use super::{api::encode, model::Direction};
use crate::routes::Route;

pub(super) fn list(project: &str, direction: Option<Direction>) -> String {
    let project = encode(project);
    match direction {
        Some(direction) => format!(
            "/factories/{project}/prompts?sort=updatedAt&dir={}",
            direction.address()
        ),
        None => format!("/factories/{project}/prompts"),
    }
}

pub(super) fn create(project: &str) -> String {
    format!("/factories/{}/cms/prompts/create", encode(project))
}

pub(super) fn edit(project: &str, block: &str, version: Option<&str>) -> String {
    let (project, block) = (encode(project), encode(block));
    match version {
        Some(version) => format!(
            "/factories/{project}/cms/prompts/{block}/edit?versionId={}",
            encode(version)
        ),
        None => format!("/factories/{project}/cms/prompts/{block}/edit"),
    }
}

pub(super) fn agent(project: &str, agent: &str) -> Route {
    Route::EditAgent {
        agent_id: agent.to_owned(),
        section: Vec::new(),
        project: Some(project.to_owned()),
        versionId: None,
    }
}
