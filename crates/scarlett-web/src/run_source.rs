use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api, shell::FactoryShell};

#[derive(Deserialize)]
struct SourceResponse {
    source: String,
}

#[component]
pub(crate) fn RunSource(project_id: String, run_id: String) -> Element {
    let request_project = project_id.clone();
    let request_run = run_id.clone();
    let source = use_resource(use_reactive!(|(request_project, request_run)| async move {
        let path = format!("/api/v1/runs/{}/source", api::encode(&request_run));
        api::get_project::<SourceResponse>(&path, &request_project).await
    }));
    let child = match &*source.read() {
        None => rsx! { p { role: "status", "Loading run source..." } },
        Some(Err(error)) => rsx! { p { role: "alert", "Could not load run source: {error}" } },
        Some(Ok(value)) => rsx! { section { h1 { "Run source" } pre { code { "{value.source}" } } } },
    };
    rsx! { FactoryShell { project_id, active: "runs".to_owned(), board_context: false, child } }
}

#[cfg(test)]
mod tests {
    use crate::routes::Route;
    use std::str::FromStr;

    #[test]
    fn source_bookmark_preserves_project_and_run() {
        assert!(matches!(
            Route::from_str("/factories/project-a/runs/run-a/source"),
            Ok(Route::RunSource { project_id, run_id }) if project_id == "project-a" && run_id == "run-a"
        ));
    }
}
