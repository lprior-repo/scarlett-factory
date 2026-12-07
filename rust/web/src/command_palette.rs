use dioxus::html::input_data::keyboard_types::Key;
use dioxus::prelude::*;
use web_sys::KeyboardEvent;

use crate::Route;

#[derive(Clone, PartialEq)]
struct Command {
    label: &'static str,
    category: &'static str,
    route: Route,
}

/// The factory id from a `/factories/:id/...` address, if the browser is inside one.
fn current_project_id() -> Option<String> {
    let path = web_sys::window()?.location().pathname().ok()?;
    let mut parts = path.split('/').filter(|part| !part.is_empty());
    match (parts.next(), parts.next()) {
        (Some("factories"), Some(id)) => Some(id.to_string()),
        _ => None,
    }
}

/// Commands offered for the current location. Factory commands appear only inside a factory.
fn commands(project_id: Option<&str>) -> Vec<Command> {
    let mut commands = vec![Command {
        label: "Switch factory",
        category: "Navigation",
        route: Route::Home {},
    }];
    let Some(project_id) = project_id else {
        return commands;
    };
    let project_id = project_id.to_string();
    let factory = |label, category, route| Command {
        label,
        category,
        route,
    };
    commands.extend([
        factory(
            "New session",
            "Sessions",
            Route::NewSession {
                project_id: project_id.clone(),
            },
        ),
        factory(
            "Go to Work",
            "Navigation",
            Route::Work {
                project_id: project_id.clone(),
                item: None,
            },
        ),
        factory(
            "Go to Overview",
            "Navigation",
            Route::Overview {
                project_id: project_id.clone(),
            },
        ),
        factory(
            "Go to Attention",
            "Navigation",
            Route::Attention {
                project_id: project_id.clone(),
            },
        ),
        factory(
            "Go to Knowledge",
            "Navigation",
            Route::Knowledge {
                project_id: project_id.clone(),
            },
        ),
        factory(
            "Go to Settings",
            "Navigation",
            Route::SettingsIndex {
                project_id: project_id.clone(),
            },
        ),
        factory(
            "New board",
            "Boards",
            Route::CreateBoard {
                project_id: project_id.clone(),
            },
        ),
    ]);
    commands
}

#[component]
pub(super) fn CommandPalette(is_open: Signal<bool>) -> Element {
    let navigator = use_navigator();
    let mut query = use_signal(String::new);
    let mut active = use_signal(|| 0usize);

    if !is_open() {
        return rsx! {};
    }

    let needle = query().to_lowercase();
    let project_id = current_project_id();
    let filtered: Vec<Command> = commands(project_id.as_deref())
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
        is_open.set(false);
        query.set(String::new());
        active.set(0);
    };
    let run = {
        let filtered = filtered.clone();
        move |index: usize| {
            if let Some(cmd) = filtered.get(index) {
                let route = cmd.route.clone();
                close();
                navigator.push(route);
            }
        }
    };

    rsx! {
        div {
            class: "command-palette-backdrop",
            onclick: move |_| close(),
            role: "dialog",
            "aria-modal": "true",
            "aria-label": "Command palette",
            div {
                class: "command-palette",
                onclick: |e| e.stop_propagation(),
                form {
                    onsubmit: {
                        let mut run = run.clone();
                        move |e: FormEvent| {
                            e.prevent_default();
                            run(selected);
                        }
                    },
                    input {
                        id: "command-input",
                        r#type: "text",
                        placeholder: "Type a command or search...",
                        value: query(),
                        autofocus: true,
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
                                Key::Escape => close(),
                                _ => {}
                            }
                        },
                    }
                }
                ul { class: "command-list",
                    if filtered.is_empty() {
                        li { class: "command-empty", "No matching commands" }
                    } else {
                        for (index, cmd) in filtered.into_iter().enumerate() {
                            li {
                                key: "{cmd.label}",
                                class: if index == selected { "command-item active" } else { "command-item" },
                                "aria-selected": "{index == selected}",
                                onclick: {
                                    let mut run = run.clone();
                                    move |_| run(index)
                                },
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

/// Opens the palette on Cmd/Ctrl+K. The listener lives for the whole page.
pub(super) fn register_shortcuts(mut is_open: Signal<bool>) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;

    let on_key = Closure::wrap(Box::new(move |e: KeyboardEvent| {
        if (e.meta_key() || e.ctrl_key()) && e.key().eq_ignore_ascii_case("k") {
            e.prevent_default();
            is_open.set(true);
        }
    }) as Box<dyn FnMut(KeyboardEvent)>);

    if let Some(window) = web_sys::window() {
        let _ = window.add_event_listener_with_callback("keydown", on_key.as_ref().unchecked_ref());
    }
    // The listener must outlive this call; the app shell never unmounts.
    on_key.forget();
}
