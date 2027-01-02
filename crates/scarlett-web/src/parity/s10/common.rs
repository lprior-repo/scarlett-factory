use std::fmt;

use dioxus::prelude::*;
use wasm_bindgen::JsCast;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientError {
    pub status: Option<u16>,
    pub message: Option<String>,
}

impl ClientError {
    pub fn http(status: u16, message: Option<String>) -> Self {
        Self {
            status: Some(status),
            message,
        }
    }

    pub fn transport(message: String) -> Self {
        Self {
            status: None,
            message: Some(message),
        }
    }

    pub fn description(&self, fallback: &str) -> String {
        self.message
            .clone()
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| fallback.to_owned())
    }
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.message, self.status) {
            (Some(message), Some(status)) => write!(formatter, "{message} ({status})"),
            (Some(message), None) => formatter.write_str(message),
            (None, Some(status)) => write!(formatter, "Request failed with HTTP {status}"),
            (None, None) => formatter.write_str("Request failed"),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyValueEntry {
    pub key: String,
    pub value: String,
}

pub fn map_from_entries(entries: &[KeyValueEntry]) -> std::collections::BTreeMap<String, String> {
    entries
        .iter()
        .filter(|entry| !entry.key.trim().is_empty())
        .map(|entry| (entry.key.trim().to_owned(), entry.value.clone()))
        .collect()
}

pub fn entries_from_map(map: &std::collections::BTreeMap<String, String>) -> Vec<KeyValueEntry> {
    map.iter()
        .map(|(key, value)| KeyValueEntry {
            key: key.clone(),
            value: value.clone(),
        })
        .collect()
}

pub fn entries_from_keys(keys: &[String]) -> Vec<KeyValueEntry> {
    keys.iter()
        .map(|key| KeyValueEntry {
            key: key.clone(),
            value: String::new(),
        })
        .collect()
}

pub fn id_is_valid(value: &str) -> bool {
    let value = value.trim();
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    value.len() <= 63
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

pub fn optional(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub fn relative_time(timestamp: &str) -> String {
    let updated = js_sys::Date::parse(timestamp);
    if !updated.is_finite() {
        return timestamp.to_owned();
    }
    let now = js_sys::Date::new_0().get_time();
    let seconds = ((now - updated) / 1000.0).max(0.0) as u64;
    match seconds {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{}m ago", seconds / 60),
        3600..86400 => format!("{}h ago", seconds / 3600),
        _ => format!("{}d ago", seconds / 86400),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToastTone {
    Default,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toast {
    pub id: u64,
    pub message: String,
    pub tone: ToastTone,
}

pub fn push_toast(
    mut toasts: Signal<Vec<Toast>>,
    mut next_id: Signal<u64>,
    message: String,
    tone: ToastTone,
) {
    let id = *next_id.peek();
    next_id.set(id + 1);
    toasts.write().push(Toast { id, message, tone });
    if tone == ToastTone::Default {
        if let Some(window) = web_sys::window() {
            let callback = wasm_bindgen::closure::Closure::once_into_js(move || {
                toasts.write().retain(|toast| toast.id != id);
            });
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(
                callback.unchecked_ref(),
                5000,
            );
        }
    }
}

#[component]
pub fn ToastHost(toasts: Vec<Toast>, on_dismiss: EventHandler<u64>) -> Element {
    rsx! {
        div { class: "fixed bottom-4 right-4 z-50 flex flex-col gap-2", aria_live: "polite",
            for toast in toasts {
                div {
                    key: "{toast.id}",
                    role: if toast.tone == ToastTone::Error { "alert" } else { "status" },
                    class: if toast.tone == ToastTone::Error {
                        "rounded-md border border-coral/40 bg-coral/10 px-3 py-2 text-sm text-coral"
                    } else {
                        "rounded-md border border-line bg-panel px-3 py-2 text-sm text-fg"
                    },
                    "{toast.message}"
                    button {
                        r#type: "button",
                        class: "ml-2 text-xs underline",
                        aria_label: "Dismiss notification",
                        onclick: move |_| on_dismiss.call(toast.id),
                        "Dismiss"
                    }
                }
            }
        }
    }
}

#[component]
pub fn LoadingState(label: &'static str) -> Element {
    rsx! {
        div { class: "rounded-md border border-line bg-panel p-4", aria_busy: "true", role: "status",
            span { class: "text-sm text-fg-muted", "{label}" }
        }
    }
}

#[component]
pub fn ErrorState(title: &'static str, message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        section { class: "rounded-md border border-line bg-panel",
            h2 { class: "border-b border-line px-4 py-3 text-sm font-medium", "{title}" }
            div { class: "flex flex-col gap-3 px-4 py-6",
                p { role: "alert", class: "text-sm text-fg-2", "{message}" }
                div {
                    button {
                        r#type: "button",
                        class: "w-fit rounded-md border border-line px-2.5 py-1 text-sm",
                        onclick: move |_| on_retry.call(()),
                        "Retry"
                    }
                }
            }
        }
    }
}

pub fn load_message(error: &ClientError, resource: &str, fallback: &str) -> String {
    if error.status == Some(403) {
        return format!("You do not have access to this project's {resource}.");
    }
    error.description(fallback)
}

pub fn edit_load_message(error: &ClientError, resource: &str, fallback: &'static str) -> String {
    if error.status == Some(404) {
        return fallback.to_owned();
    }
    load_message(error, resource, fallback)
}

pub fn app_path(path: &str) -> String {
    format!("/dioxus{path}")
}

pub fn secret_new_path(secret_path: &str, name: &str) -> String {
    app_path(&format!(
        "{secret_path}/new?name={}",
        super::api::encode(name)
    ))
}

pub fn open_secret_new_tab(secret_path: &str, name: &str) {
    let Some(window) = web_sys::window() else {
        return;
    };
    let _ = window.open_with_url_and_target_and_features(
        &secret_new_path(secret_path, name),
        "_blank",
        "noopener,noreferrer",
    );
}

#[component]
pub fn EmptyState(message: &'static str) -> Element {
    rsx! { p { class: "px-4 py-6 text-sm text-fg-muted", "{message}" } }
}

#[component]
pub fn Panel(title: &'static str, children: Element) -> Element {
    rsx! {
        section { class: "rounded-md border border-line bg-panel",
            h2 { class: "border-b border-line px-4 py-3 text-sm font-medium", "{title}" }
            {children}
        }
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct ConfirmDialogProps {
    pub title: String,
    pub description: String,
    pub pending: bool,
    pub pending_label: &'static str,
    pub on_confirm: EventHandler<()>,
    pub on_cancel: EventHandler<()>,
}

#[component]
pub fn ConfirmDialog(props: ConfirmDialogProps) -> Element {
    let mut dialog = use_signal(|| None::<web_sys::HtmlDialogElement>);
    rsx! {
        dialog {
            aria_label: "{props.title}",
            class: "w-full max-w-md rounded-md border border-line bg-panel p-4",
            onmounted: move |event: MountedEvent| {
                if let Some(element) = event.downcast::<web_sys::Element>()
                    .and_then(|node| node.dyn_ref::<web_sys::HtmlDialogElement>())
                    && element.show_modal().is_ok()
                {
                    dialog.set(Some(element.clone()));
                }
            },
            oncancel: move |event| {
                event.prevent_default();
                if !props.pending {
                    if let Some(element) = dialog.write().take() {
                        element.close();
                    }
                    props.on_cancel.call(());
                }
            },
            h2 { class: "text-base font-medium", "{props.title}" }
            p { class: "mt-2 text-sm text-fg-2", "{props.description}" }
            div { class: "mt-4 flex justify-end gap-2",
                button {
                    r#type: "button",
                    class: "rounded-md border border-line px-2.5 py-1 text-sm",
                    disabled: props.pending,
                    onclick: move |_| {
                        if !props.pending {
                            if let Some(element) = dialog.write().take() {
                                element.close();
                            }
                            props.on_cancel.call(());
                        }
                    },
                    "Cancel"
                }
                button {
                    r#type: "button",
                    class: "rounded-md border border-coral/40 bg-coral/10 px-2.5 py-1 text-sm text-coral",
                    disabled: props.pending,
                    onclick: move |_| props.on_confirm.call(()),
                    if props.pending { "{props.pending_label}" } else { "Delete" }
                }
            }
        }
    }
}

#[component]
pub fn Breadcrumb(section_label: &'static str, section_path: String, current: String) -> Element {
    rsx! {
        nav { aria_label: "Breadcrumb", class: "flex items-center gap-2 text-sm text-fg-3",
            a { href: app_path(&section_path), class: "hover:text-fg", "{section_label}" }
            span { "›" }
            span { class: "font-mono text-fg", "{current}" }
        }
    }
}

#[component]
pub fn KeyValueEditor(
    entries: Vec<KeyValueEntry>,
    add_label: &'static str,
    on_change: EventHandler<Vec<KeyValueEntry>>,
    disabled: bool,
) -> Element {
    let rows = entries.iter().cloned().enumerate().map(|(index, entry)| {
        let key_entries = entries.clone();
        let value_entries = entries.clone();
        let remove_entries = entries.clone();
        let key = entry.key.clone();
        let value = entry.value.clone();
        rsx! {
            div { key: "{key}-{index}", class: "flex items-center gap-2",
                input {
                    class: "w-1/3 rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                    aria_label: "Key",
                    value: "{key}",
                    disabled: disabled,
                    oninput: move |event| {
                        let mut next = key_entries.clone();
                        next[index].key = event.value();
                        on_change.call(next);
                    },
                }
                input {
                    class: "flex-1 rounded-md border border-line bg-transparent px-2 py-1 text-sm",
                    aria_label: "Value",
                    value: "{value}",
                    disabled: disabled,
                    oninput: move |event| {
                        let mut next = value_entries.clone();
                        next[index].value = event.value();
                        on_change.call(next);
                    },
                }
                button {
                    r#type: "button",
                    class: "rounded-md border border-line px-2 py-1 text-xs",
                    aria_label: "Remove row",
                    disabled: disabled,
                    onclick: move |_| {
                        let mut next = remove_entries.clone();
                        next.remove(index);
                        on_change.call(next);
                    },
                    "Remove"
                }
            }
        }
    });
    let add_entries = entries.clone();
    rsx! {
        div { class: "flex flex-col gap-2",
            for row in rows { {row} }
            button {
                r#type: "button",
                class: "w-fit rounded-md border border-line px-2.5 py-1 text-sm",
                disabled: disabled,
                onclick: move |_| {
                    let mut next = add_entries.clone();
                    next.push(KeyValueEntry::default());
                    on_change.call(next);
                },
                "{add_label}"
            }
        }
    }
}

#[component]
pub fn InlineError(message: Option<String>) -> Element {
    rsx! {
        if let Some(message) = message {
            p { role: "alert", class: "rounded-md border border-coral/40 bg-coral/10 px-3 py-2 text-sm text-coral", "{message}" }
        }
    }
}

#[component]
pub fn FormFooter(
    cancel_path: String,
    submit_label: String,
    pending_label: &'static str,
    busy: bool,
    can_submit: bool,
) -> Element {
    let label: String = if busy {
        pending_label.to_owned()
    } else {
        submit_label
    };
    rsx! {
        div { class: "flex justify-end gap-2",
            a {
                href: app_path(&cancel_path),
                class: if busy { "pointer-events-none rounded-md border border-line px-2.5 py-1 text-sm text-fg-muted" } else { "rounded-md border border-line px-2.5 py-1 text-sm" },
                aria_disabled: busy,
                "Cancel"
            }
            button {
                r#type: "submit",
                class: "rounded-md border border-line bg-panel px-2.5 py-1 text-sm",
                disabled: busy || !can_submit,
                "{label}"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_validation_matches_upstream_pattern() {
        assert!(id_is_valid("fabro-dev"));
        assert!(id_is_valid("a"));
        assert!(id_is_valid("0abc"));
        assert!(!id_is_valid("Bad_Id"));
        assert!(!id_is_valid("-abc"));
        assert!(!id_is_valid(""));
        assert!(!id_is_valid(&"a".repeat(64)));
        assert!(id_is_valid(&"a".repeat(63)));
    }

    #[test]
    fn entries_skip_blank_keys_and_trim() {
        let entries = vec![
            KeyValueEntry {
                key: " TZ ".into(),
                value: "UTC".into(),
            },
            KeyValueEntry {
                key: "  ".into(),
                value: "ignored".into(),
            },
        ];
        let map = map_from_entries(&entries);
        assert_eq!(map.get("TZ").map(String::as_str), Some("UTC"));
        assert_eq!(map.len(), 1);
    }

    #[test]
    fn forbidden_errors_use_project_wording() {
        let error = ClientError::http(403, Some("denied".into()));
        assert_eq!(
            load_message(&error, "secrets", "fallback"),
            "You do not have access to this project's secrets."
        );
        let error = ClientError::http(401, Some("unauthorized".into()));
        assert_eq!(load_message(&error, "secrets", "fallback"), "unauthorized");
        let error = ClientError::http(401, None);
        assert_eq!(load_message(&error, "secrets", "fallback"), "fallback");
        let error = ClientError::transport("offline".into());
        assert_eq!(load_message(&error, "secrets", "fallback"), "offline");
    }

    #[test]
    fn secret_new_path_encodes_only_the_derived_name() {
        assert_eq!(
            secret_new_path("/factories/p/settings/secrets", "API KEY/1"),
            "/dioxus/factories/p/settings/secrets/new?name=API%20KEY%2F1"
        );
    }
}
