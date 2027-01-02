use dioxus::html::input_data::keyboard_types::Key;
use dioxus::prelude::*;
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;
use wasm_bindgen::JsCast;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::closure::Closure;
use web_sys::HtmlDialogElement;
#[cfg(target_arch = "wasm32")]
use web_sys::KeyboardEvent;

use crate::{
    api, features,
    screens::SelectedProject,
    routes::Route,
    shell::{ShellCatalog, catalog_for_project},
};
use api::{BoardCatalog, Project};

#[derive(Clone, PartialEq)]
struct Command {
    label: String,
    category: &'static str,
    route: String,
}

fn current_project_id(path: &str) -> Option<&str> {
    if let Some(rest) = path.strip_prefix("/factories/") {
        return rest
            .split(['/', '?', '#'])
            .next()
            .filter(|id| !id.is_empty());
    }
    crate::routes::raw_query(path)
        .split('&')
        .find_map(|pair| pair.strip_prefix("project="))
        .filter(|id| !id.is_empty())
}

fn switch_commands(current: Option<&str>, factories: &[Project]) -> Vec<Command> {
    factories
        .iter()
        .filter(|factory| Some(factory.id.as_str()) != current)
        .map(|factory| Command {
            label: format!("Switch to {}", factory.name),
            category: "Factories",
            route: Route::FactoryHome {
                project_id: factory.id.clone(),
            }
            .to_string(),
        })
        .collect()
}

fn work_board_from_snapshot(
    snapshot: &Option<Result<(Project, BoardCatalog), api::ApiError>>,
    project_id: Option<&str>,
) -> bool {
    let Some(project_id) = project_id else {
        return false;
    };
    catalog_for_project(snapshot, project_id)
        .is_some_and(|(_, catalog)| catalog.boards.iter().any(|board| board.id == "work"))
}
fn commands(
    project_id: Option<&str>,
    factories: &[Project],
    work_board: bool,
    flags: &Option<Result<api::Features, api::ApiError>>,
) -> Vec<Command> {
    let mut commands = switch_commands(project_id, factories);
    let Some(project_id) = project_id else {
        return commands;
    };
    let project_id = project_id.to_string();
    let factory = |label: &str, category, route: String| Command {
        label: label.to_string(),
        category,
        route,
    };
    commands.push(factory(
        "New session",
        "Sessions",
        Route::NewSession {
            project_id: project_id.clone(),
        }
        .to_string(),
    ));
    for entry in crate::nav::palette_entries(work_board, flags) {
        commands.push(factory(
            entry.label,
            "Navigation",
            crate::nav::path(entry.to, entry.project_query, &project_id),
        ));
    }
    commands.push(factory(
        "New board",
        "Boards",
        Route::CreateBoard {
            project_id: project_id.clone(),
        }
        .to_string(),
    ));
    commands
}

#[component]
pub(super) fn CommandPalette(is_open: Signal<bool>) -> Element {
    let navigator = use_navigator();
    let route = use_route::<Route>();
    let mut query = use_signal(String::new);
    let mut active = use_signal(|| 0usize);
    let mut dialog = use_signal(|| None::<HtmlDialogElement>);
    let factories = use_resource(move || async move {
        if is_open() {
            Some(api::projects().await)
        } else {
            None
        }
    });
    let flags = features::use_flags();
    let shell_data = use_context::<ShellCatalog>();
    let selected_project = use_context::<SelectedProject>();

    if !is_open() {
        return rsx! {};
    }

    let needle = query().to_lowercase();
    let path = route.to_string();
    let project_id = current_project_id(&path);
    let filtered: Vec<Command> = {
        let loaded = factories.read();
        let list: &[Project] = match &*loaded {
            Some(Some(Ok(list))) => list,
            _ => &[],
        };
        let flags_snapshot = flags.read();
        let work_board = match &*shell_data.read() {
            Some(shell) => work_board_from_snapshot(&shell.read(), project_id),
            _ => false,
        };
        commands(project_id, list, work_board, &flags_snapshot)
    }
    .into_iter()
    .filter(|cmd| needle.is_empty() || cmd.label.to_lowercase().contains(&needle))
    .collect();
    let count = filtered.len();
    let selected = if count == 0 {
        0
    } else {
        active().min(count - 1)
    };

    let mut close = move || {
        if let Some(element) = dialog.write().take() {
            element.close();
        }
        is_open.set(false);
        query.set(String::new());
        active.set(0);
    };
    let mut selected_project = selected_project;
    let mut run = move |route: String| {
        match current_project_id(&route).map(str::to_owned) {
            Some(project_id) => selected_project.choose(Some(project_id)),
            None => selected_project.choose(None),
        }
        close();
        if let Some(external) = navigator.push(route) {
            tracing::warn!(?external, "Expected local route");
        }
    };
    let selection = filtered.get(selected).map(|cmd| cmd.route.clone());

    rsx! {
        dialog {
            class: "command-palette-backdrop",
            aria_label: "Command palette",
            onmounted: move |event: MountedEvent| {
                if let Some(element) = event.downcast::<web_sys::Element>()
                    .and_then(|node| node.dyn_ref::<HtmlDialogElement>())
                    && element.show_modal().is_ok()
                {
                    dialog.set(Some(element.clone()));
                } else {
                    tracing::warn!("Could not open the command palette");
                    close();
                }
            },
            onclick: move |_| close(),
            oncancel: move |event| { event.prevent_default(); close(); },
            div {
                class: "command-palette",
                onclick: |e| e.stop_propagation(),
                form {
                    onsubmit: move |e: FormEvent| {
                        e.prevent_default();
                        if let Some(route) = &selection { run(route.clone()); }
                    },
                    input {
                        id: "command-input",
                        r#type: "text",
                        placeholder: "Type a command or search...",
                        value: query(),
                        autofocus: true,
                        role: "combobox",
                        aria_label: "Find a command",
                        aria_controls: "command-list",
                        aria_expanded: true,
                        aria_activedescendant: (count > 0).then(|| format!("command-{selected}")),
                        oninput: move |e| {
                            query.set(e.value());
                            active.set(0);
                        },
                        onkeydown: move |e: Event<KeyboardData>| {
                            match e.key() {
                                Key::ArrowDown if count > 0 => {
                                    e.prevent_default();
                                    active.set((selected + 1) % count);
                                }
                                Key::ArrowUp if count > 0 => {
                                    e.prevent_default();
                                    active.set((selected + count - 1) % count);
                                }
                                _ => {}
                            }
                        },
                    }
                }
                ul { class: "command-list", id: "command-list", role: "listbox", aria_label: "Commands",
                    if filtered.is_empty() {
                        li { class: "command-empty", "No matching commands" }
                    } else {
                        for (index, cmd) in filtered.into_iter().enumerate() {
                            li {
                                key: "{cmd.route}",
                                id: "command-{index}",
                                role: "option",
                                class: if index == selected { "command-item active" } else { "command-item" },
                                "aria-selected": "{index == selected}",
                                onclick: move |_| run(cmd.route.clone()),
                                onmouseenter: move |_| active.set(index),
                                div { class: "command-label", "{cmd.label}" }
                                span { class: "command-category", "{cmd.category}" }
                            }
                        }
                    }
                }
                p { class: "command-hint", "↑↓ navigate · Enter select · Esc close" }
            }
        }
    }
}

#[cfg(target_arch = "wasm32")]
struct Shortcut {
    window: web_sys::Window,
    handler: Closure<dyn FnMut(KeyboardEvent)>,
}

#[cfg(target_arch = "wasm32")]
impl Drop for Shortcut {
    fn drop(&mut self) {
        if let Err(error) = self
            .window
            .remove_event_listener_with_callback("keydown", self.handler.as_ref().unchecked_ref())
        {
            tracing::warn!(?error, "Could not remove command shortcut");
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn use_shortcuts(_: Signal<bool>) {}

#[cfg(target_arch = "wasm32")]
pub(super) fn use_shortcuts(mut is_open: Signal<bool>) {
    use_hook(move || {
        let window = web_sys::window()?;
        let handler = Closure::wrap(Box::new(move |e: KeyboardEvent| {
            if (e.meta_key() || e.ctrl_key()) && e.key().eq_ignore_ascii_case("k") {
                e.prevent_default();
                is_open.set(true);
            }
        }) as Box<dyn FnMut(KeyboardEvent)>);
        window
            .add_event_listener_with_callback("keydown", handler.as_ref().unchecked_ref())
            .map_err(|error| tracing::warn!(?error, "Could not register command shortcut"))
            .ok()?;
        Some(Rc::new(Shortcut { window, handler }))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn factory(id: &str, name: &str) -> Project {
        Project {
            id: id.to_string(),
            name: name.to_string(),
        }
    }

    fn catalog(
        id: &str,
    ) -> Result<Option<Result<(Project, BoardCatalog), api::ApiError>>, serde_json::Error> {
        let project = factory(id, id);
        let catalog: BoardCatalog =
            serde_json::from_str(r#"{"boards":[{"id":"work","title":"Work"}]}"#)?;
        Ok(Some(Ok((project, catalog))))
    }

    fn knowledge_flags() -> Result<Option<Result<api::Features, api::ApiError>>, serde_json::Error>
    {
        Ok(Some(Ok(serde_json::from_str(r#"{"knowledge":true}"#)?)))
    }

    #[test]
    fn switch_commands_target_every_factory_but_the_current_one() {
        let factories = [
            factory("a", "Alpha"),
            factory("b", "Beta"),
            factory("c", "Gamma"),
        ];
        let commands = switch_commands(Some("b"), &factories);
        let labels: Vec<&str> = commands.iter().map(|cmd| cmd.label.as_str()).collect();
        assert_eq!(labels, ["Switch to Alpha", "Switch to Gamma"]);
        let routes: Vec<String> = commands.into_iter().map(|cmd| cmd.route).collect();
        assert_eq!(
            routes,
            [
                Route::FactoryHome {
                    project_id: "a".into()
                }
                .to_string(),
                Route::FactoryHome {
                    project_id: "c".into()
                }
                .to_string(),
            ]
        );
    }

    #[test]
    fn switch_commands_list_every_factory_outside_a_factory() {
        let factories = [factory("a", "Alpha"), factory("b", "Beta")];
        let commands = switch_commands(None, &factories);
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[1].label, "Switch to Beta");
    }

    #[test]
    fn factory_route_context_excludes_the_mount_and_query() {
        let route = Route::Work {
            project_id: "alpha".into(),
            item: None,
        };
        let path = route.to_string();
        let commands = commands(current_project_id(&path), &[], true, &None);
        assert!(commands.iter().any(|command| {
            command.route
                == Route::Attention {
                    project_id: "alpha".into(),
                }
                .to_string()
        }));
        assert_eq!(
            current_project_id("/factories/alpha?tab=work"),
            Some("alpha")
        );
        assert_eq!(current_project_id("/settings/preferences"), None);
        assert_eq!(
            current_project_id("/agent-builder/agents?project=alpha&tab=all"),
            Some("alpha")
        );
        assert_eq!(current_project_id("/agent-builder/agents?tab=all"), None);
    }

    #[test]
    fn no_data_means_no_work_board() -> Result<(), serde_json::Error> {
        assert!(!work_board_from_snapshot(&None, Some("a")));
        let project: Project = serde_json::from_str(r#"{"id":"a","name":"Alpha"}"#)?;
        let catalog: BoardCatalog =
            serde_json::from_str(r#"{"boards":[{"id":"work","title":"Work"}]}"#)?;
        let snapshot = Some(Ok((project, catalog)));
        assert!(work_board_from_snapshot(&snapshot, Some("a")));
        assert!(!work_board_from_snapshot(&snapshot, Some("b")));
        Ok(())
    }
    #[test]
    fn switching_to_a_loading_project_removes_the_previous_projects_work_command()
    -> Result<(), serde_json::Error> {
        let loaded_a = catalog("a")?;
        assert!(work_board_from_snapshot(&loaded_a, Some("a")));
        assert!(!work_board_from_snapshot(&None, Some("b")));
        assert!(!work_board_from_snapshot(&loaded_a, Some("b")));
        let commands = commands(Some("b"), &[], false, &knowledge_flags()?);
        assert!(!commands.iter().any(|command| command.label == "Go to Work"));
        assert!(
            commands
                .iter()
                .all(|command| !command.route.contains("/factories/a"))
        );
        Ok(())
    }

    #[test]
    fn a_late_response_from_project_a_does_not_restore_its_work_command()
    -> Result<(), serde_json::Error> {
        let late_a = catalog("a")?;
        assert!(!work_board_from_snapshot(&late_a, Some("b")));
        let loading_commands = commands(Some("b"), &[], false, &knowledge_flags()?);
        assert!(!loading_commands.iter().any(|command| command.label == "Go to Work"));
        assert!(
            loading_commands
                .iter()
                .all(|command| !command.route.contains("/factories/a"))
        );
        let loaded_b = catalog("b")?;
        assert!(work_board_from_snapshot(&loaded_b, Some("b")));
        let loaded_commands = commands(Some("b"), &[], true, &knowledge_flags()?);
        assert!(loaded_commands.iter().any(|command| {
            command.label == "Go to Work"
                && command.route
                    == (Route::Work {
                        project_id: "b".into(),
                        item: None,
                    })
                    .to_string()
        }));
        Ok(())
    }

    #[test]
    fn no_command_points_at_the_home_redirect() {
        let factories = [factory("a", "Alpha"), factory("b", "Beta")];
        let all = commands(Some("b"), &factories, true, &None);
        assert!(
            all.iter()
                .all(|cmd| cmd.route != Route::Home {}.to_string())
        );
    }

    #[test]
    fn builder_commands_keep_the_project_in_the_query() {
        let all = commands(Some("alpha"), &[], false, &None);
        for label in ["Go to Agent builder", "Go to Library", "Go to Templates"] {
            let command = all
                .iter()
                .find(|command| command.label == label)
                .unwrap_or_else(|| panic!("missing {label}"));
            assert!(
                command.route.ends_with("?project=alpha"),
                "{label} dropped the project: {}",
                command.route
            );
        }
    }
}
