use dioxus::prelude::*;

use super::widgets::{focus_id, focus_next};
use crate::ui::Icon;

#[derive(Clone, PartialEq)]
pub(super) struct MenuItem {
    label: String,
    disabled: bool,
    danger: bool,
}

impl MenuItem {
    pub(super) fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            disabled: false,
            danger: false,
        }
    }

    pub(super) fn disabled(self, disabled: bool) -> Self {
        Self { disabled, ..self }
    }

    pub(super) fn danger(self) -> Self {
        Self {
            danger: true,
            ..self
        }
    }
}

const fn wrapped(key: &Key, current: usize, count: usize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        Key::ArrowDown => Some((current + 1) % count),
        Key::ArrowUp => Some((current + count - 1) % count),
        Key::Home => Some(0),
        Key::End => Some(count - 1),
        _ => None,
    }
}

#[component]
pub(super) fn RowMenu(
    id: String,
    label: &'static str,
    items: Vec<MenuItem>,
    onselect: EventHandler<usize>,
    ondragstart: EventHandler<DragEvent>,
    ondragend: EventHandler<DragEvent>,
) -> Element {
    let mut open = use_signal(|| false);
    let mut current = use_signal(|| 0usize);
    let count = items.len();
    let menu_id = format!("{id}-menu");
    let first = format!("{menu_id}-0");
    let item_prefix = menu_id.clone();
    let grip = id.clone();
    rsx! {
        div { class: "prompt-menu",
            button {
                r#type: "button", class: "prompt-icon rule-grip", id: "{id}",
                aria_label: label, title: "Drag to move, or click for more actions.",
                aria_haspopup: "menu", aria_expanded: open().to_string(), aria_controls: if open() { menu_id.clone() },
                draggable: "true",
                ondragstart: move |event| ondragstart.call(event),
                ondragend: move |event| ondragend.call(event),
                onclick: move |_| {
                    current.set(0);
                    open.set(true);
                    focus_next(first.clone());
                },
                {Icon::List.draw()}
            }
            if open() {
                div { class: "prompt-menu-backdrop", "aria-hidden": "true", onclick: move |_| open.set(false) }
                div {
                    class: "prompt-menu-list", id: "{menu_id}", role: "menu", aria_label: label,
                    onkeydown: move |event| {
                        let key = event.key();
                        if matches!(key, Key::Escape | Key::Tab) {
                            event.prevent_default();
                            event.stop_propagation();
                            open.set(false);
                            focus_id(&grip);
                        } else if let Some(next) = wrapped(&key, current(), count) {
                            event.prevent_default();
                            current.set(next);
                            focus_id(&format!("{item_prefix}-{next}"));
                        }
                    },
                    for (index , item) in items.into_iter().enumerate() {
                        button {
                            key: "{index}", id: "{menu_id}-{index}", r#type: "button", role: "menuitem", tabindex: "-1",
                            class: if item.danger { "danger" },
                            aria_disabled: item.disabled.to_string(),
                            onclick: move |_| {
                                if !item.disabled {
                                    open.set(false);
                                    onselect.call(index);
                                }
                            },
                            "{item.label}"
                        }
                    }
                }
            }
        }
    }
}
