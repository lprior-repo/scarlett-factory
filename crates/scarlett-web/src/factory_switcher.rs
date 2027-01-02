use dioxus::prelude::*;

use crate::{api, screens::SelectedProject, routes::Route};

#[component]
pub(crate) fn FactorySwitcher(project_id: String, project_name: String) -> Element {
    let mut open = use_signal(|| false);
    let mut requested = use_signal(|| 0_u64);
    let mut projects = use_resource(move || async move {
        if requested() > 0 {
            Some(api::projects().await)
        } else {
            None
        }
    });
    let navigator = use_navigator();
    let mut selected_project = use_context::<SelectedProject>();
    let route = use_route::<Route>();
    let location = use_router().full_route_string();
    let panel_id = format!("factory-switcher-{project_id}");
    let current_id = project_id.clone();
    let expanded = if open() { "true" } else { "false" };

    rsx! {
        div { class: "factory-switcher", "data-testid": "factory-switcher",
            button {
                r#type: "button",
                class: "factory-switcher-toggle",
                "data-testid": "factory-switcher-toggle",
                aria_expanded: expanded,
                aria_controls: "{panel_id}",
                aria_label: "Switch factory: {project_name}",
                onclick: move |_| {
                    if !open() {
                        requested += 1;
                    }
                    open.toggle();
                },
                {crate::ui::Icon::Factory.draw()}
                span { "{project_name}" }
                {crate::ui::Icon::Switch.draw()}
            }
            div { id: "{panel_id}", class: "factory-switcher-panel", hidden: !open(),
                if open() {
                    match projects.read().as_ref().and_then(Option::as_ref) {
                        Some(Ok(list)) if list.is_empty() => rsx! {
                            p { role: "status", "No factories yet." }
                        },
                        Some(Ok(list)) => rsx! {
                            ul { aria_label: "Factories", class: "factory-switcher-list",
                                for project in list.iter() {
                                    li { key: "{project.id}",
                                        button {
                                            r#type: "button",
                                            class: "factory-option",
                                            "data-testid": "factory-option",
                                            "data-project-id": "{project.id}",
                                            aria_current: if project.id == project_id { "true" } else { "false" },
                                                onclick: {
                                                let target = project.id.clone();
                                                let current = current_id.clone();
                                                let route = route.clone();
                                                let location = location.clone();
                                                move |_| {
                                                    let target = target.clone();
                                                    let current = current.clone();
                                                    open.set(false);
                                                    if target == current {
                                                        return;
                                                    }
                                                    selected_project.choose(None);
                                                    let path = crate::routes::switch_path(&route, &location, &target);
                                                    if let Some(external) = navigator.push(path) {
                                                        tracing::warn!(?external, "Expected local route");
                                                    }
                                                }
                                            },
                                            "{project.name}"
                                        }
                                    }
                                }
                            }
                        },
                        Some(Err(error)) => rsx! {
                            p { class: "error", role: "alert", "Could not load factories: {error}" }
                            button {
                                r#type: "button",
                                onclick: move |_| projects.restart(),
                                "Retry"
                            }
                        },
                        None => rsx! {
                            p { role: "status", "Loading factories..." }
                        },
                    }
                    Link {
                        to: Route::NewFactory { project_id: project_id.clone() },
                        class: "factory-option factory-new-option",
                        "data-testid": "new-factory-option",
                        "New factory"
                    }
                }
            }
        }
    }
}
