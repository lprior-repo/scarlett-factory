use std::cell::Cell;
use std::rc::Rc;

use dioxus::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;
use web_sys::KeyboardEvent;

pub fn go(hash: &str) {
    if let Some(window) = web_sys::window() {
        if let Ok(location) = window.location().set_hash(hash) {
            let _ = location;
        }
    }
}

pub fn use_shortcut(key: &'static str, action: EventHandler<()>) {
    use_hook(move || {
        let window = web_sys::window()?;
        let pressed = Rc::new(Cell::new(false));
        let handler = Closure::wrap(Box::new(move |event: KeyboardEvent| {
            let target = event.target().and_then(|target| target.dyn_into::<web_sys::HtmlElement>().ok());
            if target.is_some_and(|target| {
                matches!(target.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT") || target.is_content_editable()
            }) {
                pressed.set(false);
                return;
            }
            let pressed_key = event.key();
            if pressed_key.eq_ignore_ascii_case("g") {
                pressed.set(true);
                return;
            }
            if pressed.replace(false) && pressed_key.eq_ignore_ascii_case(key) {
                event.prevent_default();
                action.call(());
            }
        }) as Box<dyn FnMut(KeyboardEvent)>);
        window
            .add_event_listener_with_callback("keydown", handler.as_ref().unchecked_ref())
            .ok()?;
        Some(Rc::new(Shortcut { window, handler }))
    });
}

struct Shortcut {
    window: web_sys::Window,
    handler: Closure<dyn FnMut(KeyboardEvent)>,
}

impl Drop for Shortcut {
    fn drop(&mut self) {
        let _ = self
            .window
            .remove_event_listener_with_callback("keydown", self.handler.as_ref().unchecked_ref());
    }
}

#[component]
pub fn Retry(message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "s7-error", role: "alert",
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn Empty(title: &'static str, description: &'static str) -> Element {
    rsx! {
        section { class: "s7-empty",
            h2 { "{title}" }
            p { "{description}" }
        }
    }
}

#[component]
pub fn Tabs(items: Vec<TabItem>) -> Element {
    rsx! {
        div { class: "s7-tabs", role: "tablist", aria_label: "Workflow views",
            for item in items {
                a {
                    key: "{item.label}",
                    id: "s7-tab-{item.id}",
                    role: "tab",
                    aria_selected: item.selected.to_string(),
                    aria_controls: "s7-panel-{item.id}",
                    tabindex: if item.selected { "0" } else { "-1" },
                    href: item.href,
                    onclick: move |event| {
                        if let Some(on_select) = item.on_select {
                            event.prevent_default();
                            on_select.call(());
                        }
                    },
                    "{item.label}"
                }
            }
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct TabItem {
    pub id: &'static str,
    pub label: String,
    pub href: String,
    pub selected: bool,
    pub on_select: Option<EventHandler<()>>,
}
