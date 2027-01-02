use axum::{extract::Request, http::HeaderMap};
use uuid::Uuid;

use super::super::factory_scarlett_api_responses::compose;
use super::super::parity::mastra::stored_scope::StoredScope;
use super::problem::Problem;

const PROJECT_HEADER: &str = "x-scarlett-project";

#[derive(Clone, Debug)]
pub(super) struct Scope {
    pub(super) stored: StoredScope,
    pub(super) conversation: String,
}

impl Scope {
    pub(super) fn requested(request: &Request) -> Result<Self, Problem> {
        let stored = StoredScope::of(request.extensions())
            .cloned()
            .ok_or(Problem::ProjectRequired)?;
        let Some(value) = request.headers().get(PROJECT_HEADER) else {
            return Err(Problem::ProjectRequired);
        };
        let requested = value
            .to_str()
            .ok()
            .and_then(|value| Uuid::parse_str(value).ok());
        if requested != Some(stored.project_id()) {
            return Err(Problem::ProjectNotFound);
        }
        Ok(Self {
            stored,
            conversation: compose::scope(request.extensions()).to_owned(),
        })
    }
}

pub(in super::super) fn requested_project(headers: &HeaderMap) -> Option<String> {
    headers
        .get(PROJECT_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value).ok())
        .map(|project| project.to_string())
}
