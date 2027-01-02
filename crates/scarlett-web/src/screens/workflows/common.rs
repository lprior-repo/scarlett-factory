#[cfg(target_arch = "wasm32")]
use std::{cell::Cell, rc::Rc};

use dioxus::prelude::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::{JsCast, closure::Closure};
#[cfg(target_arch = "wasm32")]
use web_sys::KeyboardEvent;

#[cfg(any(target_arch = "wasm32", test))]
pub const SEQUENCE_TIMEOUT_MS: f64 = 500.0;
#[cfg(any(target_arch = "wasm32", test))]
pub const POLL_INTERVAL_MS: u32 = 5000;

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub meta: bool,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[cfg(any(target_arch = "wasm32", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutAction {
    None,
    Prefix,
    Prevent,
    Fire,
}

#[cfg(any(target_arch = "wasm32", test))]
pub fn binding_sequence(binding: &str) -> Option<(String, String)> {
    let mut parts = binding.split("$+").map(|part| part.to_lowercase());
    let first = parts.next()?;
    let second = parts.next()?;
    if parts.next().is_some() || first.is_empty() || second.is_empty() {
        return None;
    }
    Some((first, second))
}

pub fn go(url: &str) {
    if url.starts_with("#/") {
        #[cfg(target_arch = "wasm32")]
        if let Some(window) = web_sys::window() {
            let _ = window.location().set_hash(url);
        }
        return;
    }
    if try_consume_context::<dioxus::router::RouterContext>().is_some() {
        dioxus::router::navigator().push(url.to_owned());
    }
}

#[cfg(any(target_arch = "wasm32", test))]
pub fn shortcut_action(
    key: &str,
    modifiers: Modifiers,
    consumer: bool,
    direct_target: bool,
    default_prevented: bool,
    composing: bool,
    repeat: bool,
    prefix_at: Option<f64>,
    now: f64,
) -> (ShortcutAction, Option<f64>) {
    if default_prevented || composing {
        return (ShortcutAction::None, None);
    }
    let typing = !direct_target && !modifiers.meta && !modifiers.ctrl && !modifiers.alt && consumer;
    if typing {
        return (ShortcutAction::None, None);
    }
    if modifiers != Modifiers::default() {
        return (ShortcutAction::None, None);
    }
    let key = key.to_lowercase();
    if let Some(armed) = prefix_at {
        if now - armed < SEQUENCE_TIMEOUT_MS && key == "t" {
            return (
                if repeat {
                    ShortcutAction::Prevent
                } else {
                    ShortcutAction::Fire
                },
                None,
            );
        }
    }
    if key == "g" {
        return (ShortcutAction::Prefix, Some(now));
    }
    (ShortcutAction::None, None)
}

#[cfg(target_arch = "wasm32")]
pub const KEYBOARD_CONSUMER_SELECTOR: &str = "input, textarea, select, [contenteditable=\"\"], [contenteditable=\"true\" i], [contenteditable=\"plaintext-only\" i], [role=\"combobox\"], [role=\"listbox\"], [role=\"menu\"], [role=\"menuitem\"], [role=\"option\"], [role=\"dialog\"], [role=\"alertdialog\"], [data-radix-popper-content-wrapper]";

#[cfg(target_arch = "wasm32")]
pub fn keyboard_consumer(target: Option<web_sys::EventTarget>) -> bool {
    target
        .and_then(|target| target.dyn_into::<web_sys::Element>().ok())
        .and_then(|element| element.closest(KEYBOARD_CONSUMER_SELECTOR).ok().flatten())
        .is_some()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn use_shortcut(_: &str, _: EventHandler<()>) {}

#[cfg(target_arch = "wasm32")]
pub fn use_shortcut(binding: &str, action: EventHandler<()>) {
    let sequence = binding_sequence(binding);
    use_hook(move || {
        let (prefix_key, fire_key) = sequence?;
        if prefix_key != "g" || fire_key != "t" {
            return None;
        }
        let window = web_sys::window()?;
        let pressed = Rc::new(Cell::new(None::<f64>));
        let handler_prefix = pressed.clone();
        let handler = Closure::wrap(Box::new(move |event: KeyboardEvent| {
            let target = event.target();
            let current = event.current_target();
            let direct_target = match (&target, &current) {
                (Some(target), Some(current)) => target == current,
                _ => false,
            };
            let modifiers = Modifiers {
                meta: event.meta_key(),
                ctrl: event.ctrl_key(),
                shift: event.shift_key(),
                alt: event.alt_key(),
            };
            let (next, prefix) = shortcut_action(
                &event.key(),
                modifiers,
                keyboard_consumer(target),
                direct_target,
                event.default_prevented(),
                event.is_composing() || event.key_code() == 229,
                event.repeat(),
                handler_prefix.get(),
                js_sys::Date::now(),
            );
            handler_prefix.set(prefix);
            match next {
                ShortcutAction::None => {}
                ShortcutAction::Prefix | ShortcutAction::Prevent => event.prevent_default(),
                ShortcutAction::Fire => {
                    event.prevent_default();
                    action.call(());
                }
            }
        }) as Box<dyn FnMut(KeyboardEvent)>);
        window
            .add_event_listener_with_callback("keydown", handler.as_ref().unchecked_ref())
            .ok()?;
        Some(Rc::new(Shortcut { window, handler }))
    });
}

#[cfg(target_arch = "wasm32")]
struct Shortcut {
    window: web_sys::Window,
    handler: Closure<dyn FnMut(KeyboardEvent)>,
}

#[cfg(target_arch = "wasm32")]
impl Drop for Shortcut {
    fn drop(&mut self) {
        let _ = self
            .window
            .remove_event_listener_with_callback("keydown", self.handler.as_ref().unchecked_ref());
    }
}

pub fn reload_to_sign_in() {
    #[cfg(target_arch = "wasm32")]
    if let Some(window) = web_sys::window() {
        let _ = window.location().reload();
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn use_polling<T: 'static>(_: Resource<T>) {}

#[cfg(target_arch = "wasm32")]
pub fn use_polling<T: 'static>(mut resource: Resource<T>) {
    use_future(move || async move {
        loop {
            sleep(POLL_INTERVAL_MS).await;
            if resource.finished() {
                resource.restart();
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
pub fn use_polling_while<T: 'static>(_: Resource<T>, _: impl Fn(&T) -> bool + 'static) {}

#[cfg(target_arch = "wasm32")]
pub fn use_polling_while<T: 'static>(
    mut resource: Resource<T>,
    should_poll: impl Fn(&T) -> bool + 'static,
) {
    let should_poll = std::sync::Arc::new(should_poll);
    use_future(move || {
        let should_poll = should_poll.clone();
        async move {
        loop {
            sleep(POLL_INTERVAL_MS).await;
            if !resource.finished() {
                continue;
            }
            let poll = matches!(&*resource.peek(), Some(value) if (*should_poll)(value));
            if poll {
                resource.restart();
            } else {
                return;
            }
        }
        }
    });
}

#[cfg(target_arch = "wasm32")]
async fn sleep(milliseconds: u32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                resolve.unchecked_ref(),
                milliseconds as i32,
            );
        }
    });
    let _ = wasm_bindgen_futures::JsFuture::from(promise).await;
}

#[component]
pub fn Retry(message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        div { class: "workflows-error", role: "alert",
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

#[component]
pub fn ReadFailure(error: super::client::RequestError, on_retry: EventHandler<()>) -> Element {
    let unauthorized = error.is_unauthorized();
    use_effect(use_reactive!(|unauthorized| {
        if unauthorized {
            reload_to_sign_in();
        }
    }));
    match error.status() {
        Some(401) => rsx! { p { role: "status", "Your session expired. Returning to sign in." } },
        Some(403) => rsx! { p { role: "alert", "You do not have permission to access this resource." } },
        _ => rsx! { Retry { message: error.to_string(), on_retry } },
    }
}

#[component]
pub fn Empty(title: &'static str, description: &'static str) -> Element {
    rsx! {
        section { class: "workflows-empty",
            h2 { "{title}" }
            p { "{description}" }
        }
    }
}

#[derive(Clone, PartialEq)]
pub struct TabItem {
    pub id: &'static str,
    pub label: String,
    pub href: String,
    pub selected: bool,
    pub disabled: bool,
    pub tooltip: Option<&'static str>,
    pub on_select: Option<EventHandler<()>>,
}

impl TabItem {
    pub fn link(id: &'static str, label: String, href: String, selected: bool) -> Self {
        Self {
            id,
            label,
            href,
            selected,
            disabled: false,
            tooltip: None,
            on_select: None,
        }
    }

    pub fn selectable(mut self, on_select: EventHandler<()>) -> Self {
        self.on_select = Some(on_select);
        self
    }

    pub fn disabled(id: &'static str, label: String, tooltip: &'static str) -> Self {
        Self {
            id,
            label,
            href: String::new(),
            selected: false,
            disabled: true,
            tooltip: Some(tooltip),
            on_select: None,
        }
    }
}

#[component]
pub fn Tabs(items: Vec<TabItem>) -> Element {
    rsx! {
        div { class: "workflows-tabs", role: "tablist", aria_label: "Workflow views",
            for item in items {
                if item.disabled {
                    button {
                        key: "{item.id}",
                        id: "workflows-tab-{item.id}",
                        r#type: "button",
                        role: "tab",
                        disabled: true,
                        aria_selected: "false",
                        aria_disabled: "true",
                        tabindex: "-1",
                        title: item.tooltip.unwrap_or_default(),
                        "{item.label}"
                    }
                } else {
                    Link {
                        key: "{item.id}",
                        id: "workflows-tab-{item.id}",
                        role: "tab",
                        aria_selected: item.selected.to_string(),
                        aria_controls: "workflows-panel-{item.id}",
                        tabindex: if item.selected { "0" } else { "-1" },
                        to: NavigationTarget::Internal(item.href),
                        onclick: move |event: MouseEvent| {
                            if let Some(on_select) = item.on_select.clone() {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_expires_and_requires_exact_unmodified_keys() {
        let plain = Modifiers::default();
        assert_eq!(
            shortcut_action("g", plain, false, false, false, false, false, None, 1000.0),
            (ShortcutAction::Prefix, Some(1000.0))
        );
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                false,
                false,
                false,
                false,
                false,
                Some(1000.0),
                1499.0
            )
            .0,
            ShortcutAction::Fire
        );
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                false,
                false,
                false,
                false,
                false,
                Some(1000.0),
                1500.0
            ),
            (ShortcutAction::None, None)
        );
        let modified = Modifiers {
            ctrl: true,
            ..plain
        };
        assert_eq!(
            shortcut_action(
                "g", modified, false, false, false, false, false, None, 1000.0
            )
            .0,
            ShortcutAction::None
        );
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                false,
                false,
                false,
                false,
                true,
                Some(1000.0),
                1100.0
            )
            .0,
            ShortcutAction::Prevent
        );
    }

    #[test]
    fn consumers_and_handled_events_keep_their_keys() {
        let plain = Modifiers::default();
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                true,
                false,
                false,
                false,
                false,
                Some(1000.0),
                1100.0
            )
            .0,
            ShortcutAction::None
        );
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                false,
                false,
                false,
                false,
                false,
                Some(1000.0),
                1100.0
            )
            .0,
            ShortcutAction::Fire
        );
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                false,
                false,
                true,
                false,
                false,
                Some(1000.0),
                1100.0
            )
            .0,
            ShortcutAction::None
        );
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                false,
                false,
                false,
                true,
                false,
                Some(1000.0),
                1100.0
            )
            .0,
            ShortcutAction::None
        );
        assert_eq!(
            shortcut_action(
                "t",
                plain,
                true,
                true,
                false,
                false,
                false,
                Some(1000.0),
                1100.0
            )
            .0,
            ShortcutAction::Fire
        );
    }

    #[test]
    fn unexpected_key_resets_the_prefix() {
        let plain = Modifiers::default();
        assert_eq!(
            shortcut_action(
                "x",
                plain,
                false,
                false,
                false,
                false,
                false,
                Some(1000.0),
                1100.0
            ),
            (ShortcutAction::None, None)
        );
        assert_eq!(
            shortcut_action(
                "g",
                plain,
                false,
                false,
                false,
                false,
                false,
                Some(1000.0),
                1100.0
            ),
            (ShortcutAction::Prefix, Some(1100.0))
        );
    }

    #[test]
    fn bindings_split_into_prefix_and_fire_keys() {
        assert_eq!(
            binding_sequence("g$+t"),
            Some(("g".to_owned(), "t".to_owned()))
        );
        assert_eq!(
            binding_sequence("g$+T"),
            Some(("g".to_owned(), "t".to_owned()))
        );
        assert_eq!(binding_sequence("t"), None);
        assert_eq!(binding_sequence("g$+t$+x"), None);
    }

    #[test]
    fn polling_interval_matches_upstream() {
        assert_eq!(POLL_INTERVAL_MS, 5000);
        assert_eq!(SEQUENCE_TIMEOUT_MS, 500.0);
    }
}
